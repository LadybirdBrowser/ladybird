/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::call;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::keyed_collections::canonicalize_keyed_collection_key;
use crate::runtime::map::Map;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::native_function::{RawNativeFunction, raw_native};
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, PropertyKind, define_object_class,
};
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{alias, getter, intrinsic, method, static_property_table, string};

/// %Map.prototype.set%, which the Map constructor calls directly when it finds it as the adder.
pub(crate) static SET_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::set);

/// %Map.prototype.get%, which JIT code calls through a runtime helper.
pub(crate) static GET_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::get);
/// %Map.prototype.has%, which JIT code calls through a runtime helper.
pub(crate) static HAS_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::has);
/// %Map.prototype.delete%, which JIT code calls through a runtime helper.
pub(crate) static DELETE_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::delete_);
/// The getter of %Map.prototype.size%, which JIT code calls through a runtime helper.
pub(crate) static SIZE_GETTER: RawNativeFunctionPointer = raw_native!(MapPrototype::size_getter);
/// %Map.prototype.entries%, which is also %Map.prototype%[@@iterator], and %Map.prototype.keys% and
/// %Map.prototype.values%, which JIT code calls through runtime helpers.
pub(crate) static ENTRIES_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::entries);
pub(crate) static KEYS_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::keys);
pub(crate) static VALUES_FUNCTION: RawNativeFunctionPointer = raw_native!(MapPrototype::values);

/// %Map.prototype%.
#[repr(C)]
#[derive(Trace)]
pub struct MapPrototype {
    base: Object,
    entries_function: RecordedCell<Option<Gc<FunctionObject>>>,
}

define_object_class!(MapPrototype, extends: [Object], methods: {
    initialize: MapPrototype::initialize,
    // NB: The field of the prototype only caches its entries function.
    has_internal_slots: Some(false),
    ..ORDINARY_OBJECT_METHODS
});

fn typed_this_map(vm: &Vm) -> ThrowCompletionOr<Gc<Map>> {
    typed_this_object::<Map>(vm, "Map")
}

impl MapPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<MapPrototype> {
        realm.create_object(vm, |_| MapPrototype {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            entries_function: RecordedCell::new(None),
        })
    }

    /// The original Map.prototype.entries, which is also the original Map.prototype[%Symbol.iterator%].
    pub fn entries_function(&self, vm: &Vm) -> Gc<FunctionObject> {
        if let Some(function) = self.entries_function.get() {
            return function;
        }
        let realm = Some(self.shape().realm());
        let function = RawNativeFunction::create(vm, ENTRIES_FUNCTION, 0, &NAMES.entries, realm, None, None).upcast();
        self.entries_function.set(Some(function));
        function
    }

    fn of_realm(vm: &Vm, realm: Gc<Realm>) -> Gc<MapPrototype> {
        realm
            .intrinsics()
            .map_prototype(vm)
            .downcast()
            .expect("%Map.prototype% is a MapPrototype")
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("clear", raw_native!(MapPrototype::clear), 0),
                method("delete", DELETE_FUNCTION, 1),
                intrinsic("entries", |vm, realm| {
                    Value::from_object(MapPrototype::of_realm(vm, realm).entries_function(vm))
                }),
                method("forEach", raw_native!(MapPrototype::for_each), 1),
                method("get", GET_FUNCTION, 1),
                method("getOrInsert", raw_native!(MapPrototype::get_or_insert), 2),
                method(
                    "getOrInsertComputed",
                    raw_native!(MapPrototype::get_or_insert_computed),
                    2
                ),
                method("has", HAS_FUNCTION, 1),
                method("keys", KEYS_FUNCTION, 0),
                method("set", SET_FUNCTION, 2),
                method("values", VALUES_FUNCTION, 0),
                getter("size", SIZE_GETTER),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().map_constructor(vm))
                }),
                alias("@@iterator", "entries"),
                string("@@toStringTag", "Map"),
            ]),
        );
    }

    // 24.1.3.1 Map.prototype.clear ( ), https://tc39.es/ecma262/#sec-map.prototype.clear
    fn clear(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //     a. Set p.[[Key]] to empty.
        //     b. Set p.[[Value]] to empty.
        map.map_clear(vm);

        // 4. Return undefined.
        Ok(Value::UNDEFINED)
    }

    // 24.1.3.3 Map.prototype.delete ( key ), https://tc39.es/ecma262/#sec-map.prototype.delete
    fn delete_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let key = vm.argument(0);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = canonicalize_keyed_collection_key(key);

        // 3. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //     a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, then
        //         i. Set p.[[Key]] to empty.
        //         ii. Set p.[[Value]] to empty.
        //         iii. Return true.
        // 4. Return false.
        Ok(Value::from_bool(map.map_remove(vm, key)))
    }

    // 24.1.3.4 Map.prototype.entries ( ), https://tc39.es/ecma262/#sec-map.prototype.entries
    fn entries(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let M be the this value.
        let map = typed_this_map(vm)?;

        // 2. Return ? CreateMapIterator(M, key+value).
        Ok(Value::from_object(MapIterator::create(
            vm,
            realm,
            map,
            PropertyKind::KeyAndValue,
        )))
    }

    // 24.1.3.5 Map.prototype.forEach ( callbackfn [ , thisArg ] ), https://tc39.es/ecma262/#sec-map.prototype.foreach
    fn for_each(vm: &Vm) -> ThrowCompletionOr<Value> {
        let callbackfn = vm.argument(0);
        let this_arg = vm.argument(1);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. If IsCallable(callbackfn) is false, throw a TypeError exception.
        if !callbackfn.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callbackfn]);
        }

        // 4. Let entries be M.[[MapData]].
        // 5. Let numEntries be the number of elements in entries.
        // 6. Let index be 0.
        // 7. Repeat, while index < numEntries,
        let iterator = map.begin();
        while !iterator.is_end() {
            let entry = iterator.current();

            // i. Let e be entries[index].
            // b. Set index to index + 1.
            // c. If e.[[Key]] is not empty, then
            // NOTE: This is handled by Map's IteratorImpl.

            // i. Perform ? Call(callbackfn, thisArg, « e.[[Value]], e.[[Key]], M »).
            call(
                vm,
                callbackfn,
                this_arg,
                &[entry.value, entry.key, Value::from_object(map)],
            )?;

            // ii. NOTE: The number of elements in entries may have increased during execution of callbackfn.
            // iii. Set numEntries to the number of elements in entries.
            iterator.advance();
        }

        // 8. Return undefined.
        Ok(Value::UNDEFINED)
    }

    // 24.1.3.6 Map.prototype.get ( key ), https://tc39.es/ecma262/#sec-map.prototype.get
    fn get(vm: &Vm) -> ThrowCompletionOr<Value> {
        let key = vm.argument(0);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = canonicalize_keyed_collection_key(key);

        // 3. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //    a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, return p.[[Value]].
        if let Some(result) = map.map_get(key) {
            return Ok(result);
        }

        // 4. Return undefined.
        Ok(Value::UNDEFINED)
    }

    // 1 Map.prototype.getOrInsert ( key, value ), https://tc39.es/proposal-upsert/#sec-map.prototype.getOrInsert
    fn get_or_insert(vm: &Vm) -> ThrowCompletionOr<Value> {
        let key = vm.argument(0);
        let value = vm.argument(1);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = canonicalize_keyed_collection_key(key);

        // 4. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        if let Some(result) = map.map_get(key) {
            // a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, return p.[[Value]].
            return Ok(result);
        }

        // 5. Let p be the Record { [[Key]]: key, [[Value]]: value }.
        // 6. Append p to M.[[MapData]].
        map.map_set(vm, key, value);

        // 7. Return value.
        Ok(value)
    }

    // 2 Map.prototype.getOrInsertComputed ( key, callback ), https://tc39.es/proposal-upsert/#sec-map.prototype.getOrInsertComputed
    fn get_or_insert_computed(vm: &Vm) -> ThrowCompletionOr<Value> {
        let key = vm.argument(0);
        let callback = vm.argument(1);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. If IsCallable(callback) is false, throw a TypeError exception.
        if !callback.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback]);
        }

        // 4. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = canonicalize_keyed_collection_key(key);

        // 5. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        if let Some(result) = map.map_get(key) {
            // a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, return p.[[Value]].
            return Ok(result);
        }

        // 6. Let value be ? Call(callback, undefined, « key »).
        let value = call(vm, callback, Value::UNDEFINED, &[key])?;

        // 7. NOTE: The Map may have been modified during execution of callback.

        // 8. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //     a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, then
        //         i. Set p.[[Value]] to value.
        //         ii. Return value.
        // 9. Let p be the Record { [[Key]]: key, [[Value]]: value }.
        // 10. Append p to M.[[MapData]].
        map.map_set(vm, key, value);

        // 11. Return value.
        Ok(value)
    }

    // 24.1.3.7 Map.prototype.has ( key ), https://tc39.es/ecma262/#sec-map.prototype.has
    fn has(vm: &Vm) -> ThrowCompletionOr<Value> {
        let key = vm.argument(0);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = canonicalize_keyed_collection_key(key);

        // 3. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //    a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, return true.
        // 4. Return false.
        Ok(Value::from_bool(map.map_has(key)))
    }

    // 24.1.3.8 Map.prototype.keys ( ), https://tc39.es/ecma262/#sec-map.prototype.keys
    fn keys(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let M be the this value.
        let map = typed_this_map(vm)?;

        // 2. Return ? CreateMapIterator(M, key).
        Ok(Value::from_object(MapIterator::create(
            vm,
            realm,
            map,
            PropertyKind::Key,
        )))
    }

    // 24.1.3.9 Map.prototype.set ( key, value ), https://tc39.es/ecma262/#sec-map.prototype.set
    fn set(vm: &Vm) -> ThrowCompletionOr<Value> {
        let key = vm.argument(0);
        let value = vm.argument(1);

        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. Set key to CanonicalizeKeyedCollectionKey(key).
        let key = canonicalize_keyed_collection_key(key);

        // 4. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //     a. If p.[[Key]] is not empty and SameValue(p.[[Key]], key) is true, then
        //         i. Set p.[[Value]] to value.
        //         ii. Return M.
        // 5. Let p be the Record { [[Key]]: key, [[Value]]: value }.
        // 6. Append p to M.[[MapData]].
        map.map_set(vm, key, value);

        // 7. Return M.
        Ok(Value::from_object(map))
    }

    // 24.1.3.10 get Map.prototype.size, https://tc39.es/ecma262/#sec-get-map.prototype.size
    fn size_getter(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let M be the this value.
        // 2. Perform ? RequireInternalSlot(M, [[MapData]]).
        let map = typed_this_map(vm)?;

        // 3. Let count be 0.
        // 4. For each Record { [[Key]], [[Value]] } p of M.[[MapData]], do
        //    a. If p.[[Key]] is not empty, set count to count + 1.
        let count = map.map_size();

        // 5. Return 𝔽(count).
        Ok(Value::from_f64(count as f64))
    }

    // 24.1.3.11 Map.prototype.values ( ), https://tc39.es/ecma262/#sec-map.prototype.values
    fn values(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        // 1. Let M be the this value.
        let map = typed_this_map(vm)?;

        // 2. Return ? CreateMapIterator(M, value).
        Ok(Value::from_object(MapIterator::create(
            vm,
            realm,
            map,
            PropertyKind::Value,
        )))
    }
}
