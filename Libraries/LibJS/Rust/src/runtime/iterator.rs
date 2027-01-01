/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Iterator records, the Iterator object and the iterator abstract operations.

use core::cell::Cell;
use core::ops::Deref;

use libgc_api::Trace;
use libjs_abi::Builtin;

use crate::bytecode::executable::{PropertyLookupCache, StaticPropertyLookupCacheSite};
use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::function_object::FunctionObject;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call, call_function_object};
use crate::runtime::array::Array;
use crate::runtime::array_iterator::{ArrayIterator, iterated_array_like_element, iterated_array_like_length};
use crate::runtime::async_from_sync_iterator_prototype::create_async_from_sync_iterator;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::generator_object::{GeneratorBrand, GeneratorObject};
use crate::runtime::iterator_helper::IteratorHelper;
use crate::runtime::map::Map;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::map_prototype::MapPrototype;
use crate::runtime::native_function::NativeFunction;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, PropertyKind, ShouldThrowExceptions, allocate_object,
};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::set::Set;
use crate::runtime::set_iterator::SetIterator;
use crate::runtime::set_prototype::SetPrototype;
use crate::runtime::string_iterator::StringIterator;
use crate::runtime::value_storage;
use crate::utf16::utf16_formatted;

pub use libjs_abi::IteratorHint;

/// An Iterator Record. Only [[Done]] changes after the next method has been captured.
#[derive(Trace)]
pub struct IteratorRecordImpl {
    iterator: Gc<Object>, // [[Iterator]]
    next_method: Value,   // [[NextMethod]]
    done: Cell<bool>,     // [[Done]]
}

/// An iterator whose captured next method we can call without entering a native function or
/// creating a result object. Check the receiver as well, as next methods can be borrowed.
enum BuiltinIterator {
    Array(Gc<ArrayIterator>),
    Generator(Gc<GeneratorObject>),
    Helper(Gc<IteratorHelper>),
    Map(Gc<MapIterator>),
    Set(Gc<SetIterator>),
    String(Gc<StringIterator>),
}

impl IteratorRecordImpl {
    pub fn new(iterator: Gc<Object>, next_method: Value, done: bool) -> Self {
        Self {
            done: Cell::new(done),
            iterator,
            next_method,
        }
    }

    pub fn done(&self) -> bool {
        self.done.get()
    }

    pub fn set_done(&self, done: bool) {
        self.done.set(done);
    }

    pub fn iterator(&self) -> Gc<Object> {
        self.iterator
    }

    pub fn next_method(&self) -> Value {
        self.next_method
    }

    fn builtin_iterator(&self, vm: &Vm) -> Option<BuiltinIterator> {
        let next = self.next_method();
        if !next.is_object() {
            return None;
        }
        let next = next.as_object().downcast::<NativeFunction>()?;
        let builtin = next.builtin()?;
        if Some(next.realm()) != vm.current_realm() {
            return None;
        }
        let iterator = self.iterator();
        match builtin {
            Builtin::ArrayIteratorPrototypeNext => iterator.downcast().map(BuiltinIterator::Array),
            Builtin::GeneratorPrototypeNext => iterator.downcast().map(BuiltinIterator::Generator),
            Builtin::IteratorHelperPrototypeNext => iterator.downcast().map(BuiltinIterator::Helper),
            Builtin::MapIteratorPrototypeNext => iterator.downcast().map(BuiltinIterator::Map),
            Builtin::SetIteratorPrototypeNext => iterator.downcast().map(BuiltinIterator::Set),
            Builtin::StringIteratorPrototypeNext => iterator.downcast().map(BuiltinIterator::String),
            _ => None,
        }
    }

    /// Collect into an array that has not escaped. Creating its elements cannot run user code.
    pub(crate) fn append_to_array(&self, vm: &Vm, array: &Object) -> ThrowCompletionOr<()> {
        if !self.try_append_to_array(vm, array) {
            while let Some(value) = iterator_step_value(vm, self)? {
                array.indexed_append(value, DEFAULT_ATTRIBUTES);
            }
        }
        Ok(())
    }

    /// Use the captured next method. An iterator's @@iterator may have been overridden, and
    /// Iterator.prototype.toArray does not even look it up.
    pub(crate) fn try_append_to_array(&self, vm: &Vm, array: &Object) -> bool {
        let empty = array.indexed_array_like_size() == 0;
        let consumed = match self.builtin_iterator(vm) {
            Some(BuiltinIterator::Array(iterator)) if empty => iterator.try_collect_remaining(vm, array),
            Some(BuiltinIterator::String(iterator)) if empty => {
                let string = iterator.string.get();
                StringIterator::fill_array(vm, array, string, iterator.position.get() as usize);
                iterator.position.set(string.length_in_utf16_code_units() as u32);
                true
            }
            Some(BuiltinIterator::Map(iterator)) => iterator
                .try_consume_remaining(|map, kind, start| append_map(vm, array, map, kind, start))
                .is_some(),
            Some(BuiltinIterator::Set(iterator)) => iterator
                .try_consume_remaining(|set, kind, start| append_set(vm, array, set, kind, start))
                .is_some(),
            _ => false,
        };
        if consumed {
            self.set_done(true);
        }
        consumed
    }
}

/// Avoid allocating an iterator for a collection with its original iteration methods.
pub(crate) fn try_append_collection(
    vm: &Vm,
    realm: Gc<Realm>,
    array: &Object,
    source: Gc<Object>,
    method: Gc<FunctionObject>,
) -> bool {
    if let Some(set) = source.downcast::<Set>()
        && method == SetPrototype::of_realm(vm, realm).values_function(vm)
        && realm_watchpoints::sets_are_iterated_with_builtin_iterators(vm, realm)
    {
        return append_set(vm, array, set, PropertyKind::Value, 0).is_some();
    }
    if let Some(map) = source.downcast::<Map>()
        && method == MapPrototype::of_realm(vm, realm).entries_function(vm)
        && realm_watchpoints::maps_are_iterated_with_builtin_iterators(vm, realm)
    {
        return append_map(vm, array, map, PropertyKind::KeyAndValue, 0).is_some();
    }
    false
}

fn append_map(vm: &Vm, array: &Object, map: Gc<Map>, kind: PropertyKind, start: u64) -> Option<()> {
    DeferGc::scope(vm, |defer_gc| {
        let storage = map.borrow_storage(defer_gc);
        append_entries(vm, array, kind, storage.live_entries_from(start))
    })
}

fn append_set(vm: &Vm, array: &Object, set: Gc<Set>, kind: PropertyKind, start: u64) -> Option<()> {
    DeferGc::scope(vm, |defer_gc| {
        let storage = set.borrow_storage(defer_gc);
        let entries = storage.live_entries_from(start).map(|(key, _)| (key, key));
        append_entries(vm, array, kind, entries)
    })
}

/// The entries and the destination stay live while collection is deferred.
fn append_entries(
    vm: &Vm,
    array: &Object,
    kind: PropertyKind,
    entries: impl ExactSizeIterator<Item = (Value, Value)>,
) -> Option<()> {
    let start = array.indexed_array_like_size();
    if entries.len() > value_storage::MAX_CAPACITY.saturating_sub(start) as usize {
        return None;
    }
    let realm = vm.current_realm().expect("an iterator steps in a realm");
    array.splice_indexed_elements(
        start,
        0,
        entries.map(|(key, value)| match kind {
            PropertyKind::Key => key,
            PropertyKind::Value => value,
            PropertyKind::KeyAndValue => Value::from_object(Array::create_pair(vm, realm, key, value)),
        }),
    );
    Some(())
}

// 7.4.1 Iterator Records, https://tc39.es/ecma262/#sec-iterator-records
#[repr(C)]
#[derive(Trace)]
pub struct IteratorRecord {
    header: CellHeader,
    record: IteratorRecordImpl,
}

define_cell!(IteratorRecord, Other);

impl Deref for IteratorRecord {
    type Target = IteratorRecordImpl;

    fn deref(&self) -> &IteratorRecordImpl {
        &self.record
    }
}

impl IteratorRecord {
    pub fn create(vm: &Vm, record: IteratorRecordImpl) -> Gc<IteratorRecord> {
        vm.heap().allocate(|_| IteratorRecord {
            header: CellHeader::for_class(Self::CLASS),
            record,
        })
    }
}

#[repr(C)]
#[derive(Trace)]
pub struct Iterator {
    base: Object,
    iterated: IteratorRecordImpl, // [[Iterated]]
}

define_cell!(Iterator, Object, extends: [Object]);

impl Iterator {
    pub fn create(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>, iterated: IteratorRecordImpl) -> Gc<Iterator> {
        allocate_object(vm, |_| Iterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            iterated,
        })
    }

    pub fn iterated(&self) -> &IteratorRecordImpl {
        &self.iterated
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimitiveHandling {
    IterateStringPrimitives,
    RejectPrimitives,
}

// 7.4.13 IfAbruptCloseIterator ( value, iteratorRecord ), https://tc39.es/ecma262/#sec-ifabruptcloseiterator
macro_rules! try_or_close_iterator {
    ($vm:expr, $iterator_record:expr, $expression:expr) => {
        // 1. Assert: value is a Completion Record.
        match $expression {
            // 2. If value is an abrupt completion, return ? IteratorClose(iteratorRecord, value).
            Err(throw) => {
                return Err(
                    $crate::runtime::iterator::iterator_close($vm, $iterator_record, throw.into()).release_error(),
                );
            }
            // 3. Else, set value to ! value.
            Ok(value) => value,
        }
    };
}
pub(crate) use try_or_close_iterator;

// 4 IfAbruptCloseIterators ( value, iteratorRecords ), https://tc39.es/proposal-joint-iteration/#sec-ifabruptcloseiterators
macro_rules! try_or_close_iterators {
    ($vm:expr, $iterator_records:expr, $expression:expr) => {
        // 1. Assert: value is a Completion Record.
        match $expression {
            // 2. If value is an abrupt completion, return ? IteratorCloseAll(iteratorRecords, value).
            Err(throw) => {
                return Err(
                    $crate::runtime::iterator::iterator_close_all($vm, $iterator_records, throw.into()).release_error(),
                );
            }
            // 3. Else, set value to value.[[Value]].
            Ok(value) => value,
        }
    };
}
pub(crate) use try_or_close_iterators;

// 7.4.2 GetIteratorDirect ( obj ), https://tc39.es/ecma262/#sec-getiteratordirect
pub fn get_iterator_direct(vm: &Vm, object: Gc<Object>) -> ThrowCompletionOr<IteratorRecordImpl> {
    // 1. Let nextMethod be ? Get(obj, "next").
    let next_method = object.get_with_cache(
        vm,
        &NAMES.next,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::GetIteratorDirectNext),
    )?;

    // 2. Let iteratorRecord be Record { [[Iterator]]: obj, [[NextMethod]]: nextMethod, [[Done]]: false }.
    // 3. Return iteratorRecord.
    Ok(IteratorRecordImpl::new(object, next_method, false))
}

// 7.4.3 GetIteratorFromMethod ( obj, method ), https://tc39.es/ecma262/#sec-getiteratorfrommethod
pub fn get_iterator_from_method_impl(
    vm: &Vm,
    object: Value,
    method: Gc<FunctionObject>,
) -> ThrowCompletionOr<IteratorRecordImpl> {
    // 1. Let iterator be ? Call(method, obj).
    let iterator = call_function_object(vm, method, object, &[])?;

    // 2. If iterator is not an Object, throw a TypeError exception.
    if !iterator.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotIterable, &[&object]);
    }

    // 3. Let nextMethod be ? Get(iterator, "next").
    let next_method = iterator.get_with_cache(
        vm,
        &NAMES.next,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::GetIteratorFromMethodNext),
    )?;

    // 4. Let iteratorRecord be the Iterator Record { [[Iterator]]: iterator, [[NextMethod]]: nextMethod, [[Done]]: false }.
    let iterator_record = IteratorRecordImpl::new(iterator.as_object(), next_method, false);

    // 5. Return iteratorRecord.
    Ok(iterator_record)
}

// 7.4.4 GetIterator ( obj, kind ), https://tc39.es/ecma262/#sec-getiterator
pub fn get_iterator_impl(vm: &Vm, object: Value, kind: IteratorHint) -> ThrowCompletionOr<IteratorRecordImpl> {
    get_iterator_impl_with_cache(
        vm,
        object,
        kind,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::GetIteratorMethod),
    )
}

/// GetIterator, with the cache that the lookup of @@iterator for synchronous iteration uses.
pub fn get_iterator_impl_with_cache(
    vm: &Vm,
    object: Value,
    kind: IteratorHint,
    iterator_method_cache: &PropertyLookupCache,
) -> ThrowCompletionOr<IteratorRecordImpl> {
    let method;
    let iterator_symbol = PropertyKey::from(vm.well_known_symbols().iterator);

    // 1. If kind is async, then
    if kind == IteratorHint::Async {
        // a. Let method be ? GetMethod(obj, @@asyncIterator).
        method = object.get_method(vm, &PropertyKey::from(vm.well_known_symbols().async_iterator))?;

        // b. If method is undefined, then
        if method.is_none() {
            // i. Let syncMethod be ? GetMethod(obj, @@iterator).
            let sync_method = object.get_method_with_cache(
                vm,
                &iterator_symbol,
                vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::GetIteratorSyncMethod),
            )?;

            // ii. If syncMethod is undefined, throw a TypeError exception.
            let Some(sync_method) = sync_method else {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotIterable, &[&object]);
            };

            // iii. Let syncIteratorRecord be ? GetIteratorFromMethod(obj, syncMethod).
            let sync_iterator_record = get_iterator_from_method_impl(vm, object, sync_method)?;

            // iv. Return CreateAsyncFromSyncIterator(syncIteratorRecord).
            return Ok(create_async_from_sync_iterator(
                vm,
                IteratorRecord::create(vm, sync_iterator_record),
            ));
        }
    }
    // 2. Else,
    else {
        // a. Let method be ? GetMethod(obj, @@iterator).
        method = object.get_method_with_cache(vm, &iterator_symbol, iterator_method_cache)?;
    }

    // 3. If method is undefined, throw a TypeError exception.
    let Some(method) = method else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotIterable, &[&object]);
    };

    // 4. Return ? GetIteratorFromMethod(obj, method).
    get_iterator_from_method_impl(vm, object, method)
}

/// Steps 2 and 3 of GetIterator for synchronous iteration: the iterator method of `object`, through the cache
/// `iterator_method_cache`.
pub fn get_sync_iterator_method(
    vm: &Vm,
    object: Value,
    iterator_method_cache: &PropertyLookupCache,
) -> ThrowCompletionOr<Gc<FunctionObject>> {
    // 2. Else,
    // a. Let method be ? GetMethod(obj, @@iterator).
    let method = object.get_method_with_cache(
        vm,
        &PropertyKey::from(vm.well_known_symbols().iterator),
        iterator_method_cache,
    )?;

    // 3. If method is undefined, throw a TypeError exception.
    let Some(method) = method else {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotIterable, &[&object]);
    };
    Ok(method)
}

pub fn get_iterator(vm: &Vm, object: Value, kind: IteratorHint) -> ThrowCompletionOr<Gc<IteratorRecord>> {
    Ok(IteratorRecord::create(vm, get_iterator_impl(vm, object, kind)?))
}

// 7.4.5 GetIteratorFlattenable ( obj, primitiveHandling ), https://tc39.es/ecma262/#sec-getiteratorflattenable
pub fn get_iterator_flattenable(
    vm: &Vm,
    object: Value,
    primitive_handling: PrimitiveHandling,
) -> ThrowCompletionOr<IteratorRecordImpl> {
    // 1. If obj is not an Object, then
    if !object.is_object() {
        // a. If primitiveHandling is reject-primitives, throw a TypeError exception.
        if primitive_handling == PrimitiveHandling::RejectPrimitives {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&object]);
        }

        // b. Assert: primitiveHandling is iterate-string-primitives.
        debug_assert!(primitive_handling == PrimitiveHandling::IterateStringPrimitives);

        // c. If obj is not a String, throw a TypeError exception.
        if !object.is_string() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAString, &[&object]);
        }
    }

    // 2. Let method be ? GetMethod(obj, %Symbol.iterator%).
    let method = object.get_method_with_cache(
        vm,
        &PropertyKey::from(vm.well_known_symbols().iterator),
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::GetIteratorFlattenableMethod),
    )?;

    // 3. If method is undefined, then
    let iterator = match method {
        // a. Let iterator be obj.
        None => object,
        // 4. Else,
        // a. Let iterator be ? Call(method, obj).
        Some(method) => call_function_object(vm, method, object, &[])?,
    };

    // 5. If iterator is not an Object, throw a TypeError exception.
    if !iterator.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&iterator]);
    }

    // 6. Return ? GetIteratorDirect(iterator).
    get_iterator_direct(vm, iterator.as_object())
}

// 7.4.6 IteratorNext ( iteratorRecord [ , value ] ), https://tc39.es/ecma262/#sec-iteratornext
pub fn iterator_next(
    vm: &Vm,
    iterator_record: &IteratorRecordImpl,
    value: Option<Value>,
) -> ThrowCompletionOr<Gc<Object>> {
    let iterator = Value::from_object(iterator_record.iterator());
    let result = match value {
        // 1. If value is not present, then
        // a. Let result be Completion(Call(iteratorRecord.[[NextMethod]], iteratorRecord.[[Iterator]])).
        None => call(vm, iterator_record.next_method(), iterator, &[]),
        // 2. Else,
        // a. Let result be Completion(Call(iteratorRecord.[[NextMethod]], iteratorRecord.[[Iterator]], « value »)).
        Some(value) => call(vm, iterator_record.next_method(), iterator, &[value]),
    };

    // 3. If result is a throw completion, then
    let result_value = match result {
        Err(throw) => {
            // a. Set iteratorRecord.[[Done]] to true.
            iterator_record.set_done(true);

            // b. Return ? result.
            return Err(throw);
        }
        // 4. Set result to ! result.
        Ok(result_value) => result_value,
    };

    // 5. If result is not an Object, then
    if !result_value.is_object() {
        // a. Set iteratorRecord.[[Done]] to true.
        iterator_record.set_done(true);

        // b. Throw a TypeError exception.
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::IterableNextBadReturn, &[]);
    }

    // 6. Return result.
    Ok(result_value.as_object())
}

// 7.4.7 IteratorComplete ( iteratorResult ), https://tc39.es/ecma262/#sec-iteratorcomplete
pub fn iterator_complete(vm: &Vm, iterator_result: Gc<Object>) -> ThrowCompletionOr<bool> {
    // 1. Return ToBoolean(? Get(iterResult, "done")).
    Ok(iterator_result
        .get_with_cache(
            vm,
            &NAMES.done,
            vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::IteratorCompleteDone),
        )?
        .to_boolean())
}

// 7.4.8 IteratorValue ( iteratorResult ), https://tc39.es/ecma262/#sec-iteratorvalue
pub fn iterator_value(vm: &Vm, iterator_result: Gc<Object>) -> ThrowCompletionOr<Value> {
    // 1. Return ? Get(iterResult, "value").
    iterator_result.get_with_cache(
        vm,
        &NAMES.value,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::IteratorValueValue),
    )
}

// NB: We must not retrieve the iterated value in an observable manner when IteratorStep is invoked. In the slow path,
//     we have to access the value via get(NAMES.value), so we must take care to avoid this.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WithValue {
    No,
    Yes,
}

fn iterator_step_impl(
    vm: &Vm,
    iterator_record: &IteratorRecordImpl,
    with_value: WithValue,
) -> ThrowCompletionOr<Option<Value>> {
    // NB: IteratorNext, IteratorStep and IteratorStepValue all mark the record done on abrupt completion.
    let step = iterator_next_value(vm, iterator_record, with_value);
    if !matches!(step, Ok(Some(_))) {
        iterator_record.set_done(true);
    }
    step
}

fn iterator_next_value(
    vm: &Vm,
    iterator_record: &IteratorRecordImpl,
    with_value: WithValue,
) -> ThrowCompletionOr<Option<Value>> {
    // 7.4.9 IteratorStep ( iteratorRecord ), https://tc39.es/ecma262/#sec-iteratorstep
    // 1. Let result be ? IteratorNext(iteratorRecord).
    let result = match iterator_record.builtin_iterator(vm) {
        Some(BuiltinIterator::Array(iterator)) => return iterator.step(vm),
        Some(BuiltinIterator::Map(iterator)) => return Ok(iterator.step(vm)),
        Some(BuiltinIterator::Set(iterator)) => return Ok(iterator.step(vm)),
        Some(BuiltinIterator::String(iterator)) => return Ok(iterator.step(vm)),
        Some(BuiltinIterator::Helper(helper)) => {
            let result = helper.resume(vm, Value::UNDEFINED, GeneratorBrand::IteratorHelper)?;
            return Ok((!result.done).then_some(result.value));
        }
        Some(BuiltinIterator::Generator(generator)) => {
            let result = generator.resume(vm, Value::UNDEFINED, GeneratorBrand::Empty)?;
            // NB: yield* forwards the delegate's result object. Its done and value properties are observable.
            if !result.value_is_iterator_result {
                return Ok((!result.done).then_some(result.value));
            }
            result.value.as_object()
        }
        None => iterator_next(vm, iterator_record, None)?,
    };

    // 2. Let done be Completion(IteratorComplete(result)).
    // 5. If done is true, then
    // b. Return DONE.
    if iterator_complete(vm, result)? {
        return Ok(None);
    }

    // 6. Return result.
    // NB: IteratorStep callers only need to know that there was a result.
    if with_value == WithValue::No {
        return Ok(Some(Value::UNDEFINED));
    }

    // 7.4.10 IteratorStepValue ( iteratorRecord ), https://tc39.es/ecma262/#sec-iteratorstepvalue
    // 3. Let value be Completion(IteratorValue(result)).
    // 5. Return ? value.
    Ok(Some(iterator_value(vm, result)?))
}

// 7.4.9 IteratorStep ( iteratorRecord ), https://tc39.es/ecma262/#sec-iteratorstep
/// Whether there was another result, without accessing its value.
pub fn iterator_step(vm: &Vm, iterator_record: &IteratorRecordImpl) -> ThrowCompletionOr<bool> {
    Ok(iterator_step_impl(vm, iterator_record, WithValue::No)?.is_some())
}

// 7.4.10 IteratorStepValue ( iteratorRecord ), https://tc39.es/ecma262/#sec-iteratorstepvalue
pub fn iterator_step_value(vm: &Vm, iterator_record: &IteratorRecordImpl) -> ThrowCompletionOr<Option<Value>> {
    iterator_step_impl(vm, iterator_record, WithValue::Yes)
}

// 7.4.11 IteratorClose ( iteratorRecord, completion , https://tc39.es/ecma262/#sec-iteratorclose
// 7.4.13 AsyncIteratorClose ( iteratorRecord, completion ), https://tc39.es/ecma262/#sec-asynciteratorclose
// NOTE: These only differ in that async awaits the inner value after the call.
// NB: AsyncIteratorClose is not implemented here. It is inlined as bytecode
//     by the codegen, using the Await bytecode op to yield naturally instead of
//     spinning the event loop synchronously.
fn iterator_close_impl(
    vm: &Vm,
    iterator_record: &IteratorRecordImpl,
    completion: Completion,
    return_method_cache: &PropertyLookupCache,
) -> Completion {
    // 1. Assert: Type(iteratorRecord.[[Iterator]]) is Object.

    // 2. Let iterator be iteratorRecord.[[Iterator]].
    let iterator = Value::from_object(iterator_record.iterator());

    // 3. Let innerResult be Completion(GetMethod(iterator, "return")).
    let mut inner_result: ThrowCompletionOr<Value> = Ok(Value::UNDEFINED);
    let get_method_result = iterator.get_method_with_cache(vm, &NAMES.return_, return_method_cache);
    if let Err(throw) = get_method_result {
        inner_result = Err(throw);
    }

    // 4. If innerResult.[[Type]] is normal, then
    if let Ok(return_method) = get_method_result {
        // a. Let return be innerResult.[[Value]].
        // b. If return is undefined, return ? completion.
        let Some(return_method) = return_method else {
            return completion;
        };

        // c. Set innerResult to Completion(Call(return, iterator)).
        inner_result = call_function_object(vm, return_method, iterator, &[]);
    }

    // 5. If completion.[[Type]] is throw, return ? completion.
    if completion.is_error() {
        return completion;
    }

    // 6. If innerResult.[[Type]] is throw, return ? innerResult.
    let inner_value = match inner_result {
        Err(throw) => return throw.into(),
        Ok(inner_value) => inner_value,
    };

    // 7. If Type(innerResult.[[Value]]) is not Object, throw a TypeError exception.
    if !inner_value.is_object() {
        return vm
            .throw_completion::<Value>(ErrorKind::TypeError, ErrorType::IterableReturnBadReturn, &[])
            .into();
    }

    // 8. Return ? completion.
    completion
}

// 7.4.11 IteratorClose ( iteratorRecord, completion , https://tc39.es/ecma262/#sec-iteratorclose
pub fn iterator_close(vm: &Vm, iterator_record: &IteratorRecordImpl, completion: Completion) -> Completion {
    iterator_close_impl(
        vm,
        iterator_record,
        completion,
        vm.static_property_lookup_cache(StaticPropertyLookupCacheSite::IteratorCloseReturn),
    )
}

/// IteratorClose, with the cache that the lookup of the return method uses.
pub fn iterator_close_with_cache(
    vm: &Vm,
    iterator_record: &IteratorRecordImpl,
    completion: Completion,
    return_method_cache: &PropertyLookupCache,
) -> Completion {
    iterator_close_impl(vm, iterator_record, completion, return_method_cache)
}

// 7.4.12 IteratorCloseAll ( iters, completion ), https://tc39.es/ecma262/#sec-iteratorclose
pub fn iterator_close_all(
    vm: &Vm,
    iterator_records: &MarkedVec<'_, Gc<IteratorRecord>>,
    mut completion: Completion,
) -> Completion {
    // 1. For each element iter of iters, in reverse List order, do
    for index in (0..iterator_records.len()).rev() {
        let iterator_record = iterator_records.get(index).expect("the index is within the records");

        // a. Set completion to Completion(IteratorClose(iter, completion)).
        completion = iterator_close(vm, &iterator_record, completion);
    }

    // 2. Return ? completion.
    completion
}

// 7.4.15 CreateIteratorResultObject ( value, done ), https://tc39.es/ecma262/#sec-createiterresultobject
pub fn create_iterator_result_object(vm: &Vm, realm: Gc<Realm>, value: Value, done: bool) -> Gc<Object> {
    // 1. Let obj be OrdinaryObjectCreate(%Object.prototype%).
    let object = Object::create_with_premade_shape(vm, realm.iterator_result_object_shape());

    // 2. Perform ! CreateDataPropertyOrThrow(obj, "value", value).
    object.initialize_direct(realm.iterator_result_object_value_offset(), value);

    // 3. Perform ! CreateDataPropertyOrThrow(obj, "done", done).
    object.initialize_direct(realm.iterator_result_object_done_offset(), Value::from_bool(done));

    // 4. Return obj.
    object
}

/// The iterator result object that the builtin `next` of an iterator makes of its next value, or of None at the end.
pub(crate) fn create_iterator_result_of_step(vm: &Vm, step: Option<Value>) -> Value {
    let realm = vm.current_realm().expect("a builtin runs in a realm");
    let result = create_iterator_result_object(vm, realm, step.unwrap_or(Value::UNDEFINED), step.is_none());
    Value::from_object(result)
}

// 7.4.17 IteratorToList ( iteratorRecord ), https://tc39.es/ecma262/#sec-iteratortolist
pub fn iterator_to_list<'vm>(
    vm: &'vm Vm,
    iterator_record: &IteratorRecordImpl,
) -> ThrowCompletionOr<MarkedVec<'vm, Value>> {
    // 1. Let values be a new empty List.
    let values = MarkedVec::new(vm);

    // 2. Repeat,
    loop {
        // a. Let next be ? IteratorStepValue(iteratorRecord).
        let next = iterator_step_value(vm, iterator_record)?;

        // b. If next is DONE, then
        let Some(next) = next else {
            // i. Return values.
            return Ok(values);
        };

        // c. Append next to values.
        values.push(next);
    }
}

// 7.3.36 SetterThatIgnoresPrototypeProperties ( thisValue, home, p, v ), https://tc39.es/ecma262/#sec-SetterThatIgnoresPrototypeProperties
pub fn setter_that_ignores_prototype_properties(
    vm: &Vm,
    this: Value,
    home: Gc<Object>,
    property: &PropertyKey,
    value: Value,
) -> ThrowCompletionOr<()> {
    // 1. If this is not an Object, then
    if !this.is_object() {
        // a. Throw a TypeError exception.
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&this]);
    }

    let this_object = this.as_object();

    // 2. If this is home, then
    if this_object == home {
        // a. NOTE: Throwing here emulates assignment to a non-writable data property on the home object in strict mode code.
        // b. Throw a TypeError exception.
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::DescWriteNonWritable, &[&this]);
    }

    // 3. Let desc be ? this.[[GetOwnProperty]](p).
    let descriptor = this_object.internal_get_own_property(vm, property)?;

    // 4. If desc is undefined, then
    if descriptor.is_none() {
        // a. Perform ? CreateDataPropertyOrThrow(this, p, v).
        this_object.create_data_property_or_throw(vm, property, value)?;
    }
    // 5. Else,
    else {
        // a. Perform ? Set(this, p, v, true).
        this_object.set(vm, property, value, ShouldThrowExceptions::Yes)?;
    }

    // 6. Return unused.
    Ok(())
}

/// get_iterator_values() for an array that is iterated with the array iterators of `realm` without anything observing
/// them (see `realm_watchpoints::array_is_iterated_unobservably()`).
fn get_array_values(
    vm: &Vm,
    realm: Gc<Realm>,
    array: Gc<Object>,
    mut callback: impl FnMut(Value) -> Option<Completion>,
) -> Completion {
    let mut index = 0;
    loop {
        let length = match iterated_array_like_length(vm, &array) {
            Ok(length) => length,
            Err(throw) => return throw.into(),
        };
        if index >= length {
            return Completion::normal(Value::UNDEFINED);
        }
        let value = match iterated_array_like_element(vm, &array, index) {
            Ok(value) => value,
            Err(throw) => return throw.into(),
        };
        index += 1;

        if let Some(completion) = callback(value) {
            if realm_watchpoints::array_iterators_have_no_return(vm, realm) {
                return completion;
            }
            // NB: The callback gave array iterators a return method. The iterator that it gets as its this value is
            //     one that nothing saw before, so it may be made now.
            let iterator = ArrayIterator::create(vm, realm, Value::from_object(array), PropertyKind::Value);
            iterator.index.set(index);
            // NB: IteratorClose does not use the next method.
            let iterator_record = IteratorRecordImpl::new(iterator.upcast(), Value::UNDEFINED, false);
            return iterator_close(vm, &iterator_record, completion);
        }
    }
}

// Non-standard
/// Iterates `iterable`, handing each value to `callback`, and closes the iterator with the completion the callback
/// returns to stop early.
pub fn get_iterator_values(
    vm: &Vm,
    iterable: Value,
    mut callback: impl FnMut(Value) -> Option<Completion>,
) -> Completion {
    // OPTIMIZATION: Nothing can observe the iterator of an array that is iterated with the array iterators of the
    //               realm, so its elements are read like the iterator would read them, without making it.
    if iterable.is_object()
        && iterable.as_object().downcast::<Array>().is_some()
        && let Some(realm) = vm.current_realm()
        && realm_watchpoints::array_is_iterated_unobservably(vm, realm, &iterable.as_object())
    {
        return get_array_values(vm, realm, iterable.as_object(), callback);
    }

    let iterator_record = match get_iterator_impl(vm, iterable, IteratorHint::Sync) {
        Ok(iterator_record) => iterator_record,
        Err(throw) => return throw.into(),
    };

    loop {
        let next = match iterator_step_value(vm, &iterator_record) {
            Ok(next) => next,
            Err(throw) => return throw.into(),
        };
        let Some(next) = next else {
            return Completion::normal(Value::UNDEFINED);
        };

        if let Some(completion) = callback(next) {
            return iterator_close(vm, &iterator_record, completion);
        }
    }
}

// 24.1.1.2 AddEntriesFromIterable ( target, iterable, adder ), https://tc39.es/ecma262/#sec-add-entries-from-iterable
/// `add_entry` is the adder, which knows its target.
pub fn add_entries_from_iterable(
    vm: &Vm,
    iterable: Value,
    add_entry: impl Fn(Value, Value) -> ThrowCompletionOr<()>,
) -> ThrowCompletionOr<()> {
    let add_next = |next: Value| -> ThrowCompletionOr<()> {
        // c. If next is not an Object, then
        if !next.is_object() {
            // i. Let error be ThrowCompletion(a newly created TypeError object).
            // ii. Return ? IteratorClose(iteratorRecord, error).
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::NotAnObject,
                &[&utf16_formatted("Iterator value {}", &[&next])],
            );
        }

        // OPTIMIZATION: The two Gets of a packed entry only read its elements.
        if let Some((key, value)) = next.as_object().packed_entry() {
            return add_entry(key, value);
        }

        // d. Let key be Completion(Get(next, "0")).
        // e. IfAbruptCloseIterator(key, iteratorRecord).
        let key = next.as_object().get(vm, &PropertyKey::from(0))?;

        // f. Let value be Completion(Get(next, "1")).
        // g. IfAbruptCloseIterator(value, iteratorRecord).
        let value = next.as_object().get(vm, &PropertyKey::from(1))?;

        // h. Let status be Completion(Call(adder, target, « key, value »)).
        // i. IfAbruptCloseIterator(status, iteratorRecord).
        add_entry(key, value)
    };

    // 1. Let iteratorRecord be ? GetIterator(iterable, sync).
    // 2. Repeat,
    //     a. Let next be ? IteratorStepValue(iteratorRecord).
    //     b. If next is done, return target.
    get_iterator_values(vm, iterable, |next| add_next(next).err().map(Completion::from)).into_throw_completion_or()?;
    Ok(())
}
