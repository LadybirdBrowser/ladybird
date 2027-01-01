/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashMap;

use crate::gc::root::MarkedVec;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{
    SYMBOL_SPECIES_GETTER, call, call_function_object, ordinary_create_from_constructor_of, require_object_coercible,
};
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::{add_entries_from_iterable, get_iterator_values};
use crate::runtime::keyed_collections::canonicalize_keyed_collection_key;
use crate::runtime::map::Map;
use crate::runtime::map_prototype;
use crate::runtime::native_function::{NativeFunction, define_constructor, raw_native};
use crate::runtime::realm::Realm;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::static_properties::{getter, length, method, prototype, static_property_table, string};
use crate::runtime::value::same_value;
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;
use crate::runtime::value_traits::value_traits_hash;

define_constructor!(MapConstructor, Map, requires_new: "Map");

/// The groups of GroupBy with the zero key coercion.
struct ValueKeyedGroups<'vm> {
    vm: &'vm Vm,
    keys: MarkedVec<'vm, Value>,
    elements: Vec<MarkedVec<'vm, Value>>,
    /// The groups by the ValueTraits hash of their key, which keeps the keys themselves in the marked list only.
    group_indices_by_key_hash: HashMap<u64, Vec<usize>>,
}

impl<'vm> ValueKeyedGroups<'vm> {
    fn find(&self, key: Value, key_hash: u64) -> Option<usize> {
        let candidates = self.group_indices_by_key_hash.get(&key_hash)?;
        candidates.iter().copied().find(|&index| {
            // AddValueToKeyedGroup uses SameValue on the keys on Step 1.a.
            same_value(self.keys.get(index).expect("the group exists"), key)
        })
    }

    // 7.3.36 GroupBy ( items, callbackfn, keyCoercion ), https://tc39.es/ecma262/#sec-groupby
    fn collect(vm: &'vm Vm, items: Value, callback_function: Value) -> ThrowCompletionOr<Self> {
        // 1. Perform ? RequireObjectCoercible(items).
        require_object_coercible(vm, items)?;

        // 2. If IsCallable(callbackfn) is false, throw a TypeError exception.
        if !callback_function.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback_function]);
        }

        // 3. Let groups be a new empty List.
        let mut groups = Self {
            vm,
            keys: MarkedVec::new(vm),
            elements: Vec::new(),
            group_indices_by_key_hash: HashMap::new(),
        };

        // 4-6. Iterate items, closing the iterator on an abrupt completion.
        let mut k: u64 = 0;
        let mut visit = |value| -> ThrowCompletionOr<()> {
            // e-h. Call the callback and canonicalize its key for Map.groupBy.
            let key = call(
                vm,
                callback_function,
                Value::UNDEFINED,
                &[value, Value::from_f64(k as f64)],
            )?;

            // i. Perform AddValueToKeyedGroup(groups, key, value).
            groups.add_value_to_keyed_group(canonicalize_keyed_collection_key(key), value);

            // j. Set k to k + 1.
            k += 1;
            // a. Check the limit before the next iterator step.
            if k as f64 >= MAX_ARRAY_LIKE_INDEX {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
            }
            Ok(())
        };
        get_iterator_values(vm, items, |value| visit(value).err().map(Completion::from)).into_throw_completion_or()?;
        Ok(groups)
    }

    // 7.3.35 AddValueToKeyedGroup ( groups, key, value ), https://tc39.es/ecma262/#sec-add-value-to-keyed-group
    fn add_value_to_keyed_group(&mut self, key: Value, value: Value) {
        // 1. For each Record { [[Key]], [[Elements]] } g of groups, do
        //      a. If SameValue(g.[[Key]], key) is true, then
        let key_hash = value_traits_hash(key);
        if let Some(existing_group) = self.find(key, key_hash) {
            // i. Assert: exactly one element of groups meets this criteria.

            // ii. Append value as the last element of g.[[Elements]].
            self.elements[existing_group].push(value);

            // iii. Return unused.
            return;
        }

        // 2. Let group be the Record { [[Key]]: key, [[Elements]]: « value » }.
        let new_elements = MarkedVec::new(self.vm);
        new_elements.push(value);

        // 3. Append group as the last element of groups.
        self.group_indices_by_key_hash
            .entry(key_hash)
            .or_default()
            .push(self.keys.len());
        self.keys.push(key);
        self.elements.push(new_elements);

        // 4. Return unused.
    }
}

impl MapConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 24.1.2.2 Map.prototype, https://tc39.es/ecma262/#sec-map.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().map_prototype(vm)) }),
                method("groupBy", raw_native!(MapConstructor::group_by), 2),
                getter("@@species", SYMBOL_SPECIES_GETTER),
                length(0),
                string("name", "Map"),
            ]),
        );
    }

    // 24.1.1.1 Map ( [ iterable ] ), https://tc39.es/ecma262/#sec-map-iterable
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("a constructor runs in a realm");

        let map = Self::create_map(vm, realm, new_target)?;

        if vm.argument(0).is_nullish() {
            return Ok(map.upcast());
        }

        let adder = map.get(vm, &NAMES.set)?;
        if !adder.is_function() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::NotAFunction,
                &[&"'set' property of Map"],
            );
        }
        let adder = adder.as_function();
        // OPTIMIZATION: Calling %Map.prototype.set% with the map as its this value only sets the entry.
        let adder_is_intrinsic = is_raw_native_function_running(vm, adder, map_prototype::SET_FUNCTION);

        add_entries_from_iterable(vm, vm.argument(0), |key, value| {
            if adder_is_intrinsic {
                map.map_set(vm, canonicalize_keyed_collection_key(key), value);
            } else {
                call_function_object(vm, adder, Value::from_object(map), &[key, value])?;
            }
            Ok(())
        })?;

        Ok(map.upcast())
    }

    /// The new empty Map of `new Map()` with NewTarget, in the realm of the constructor.
    pub(crate) fn create_map(vm: &Vm, realm: Gc<Realm>, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Map>> {
        ordinary_create_from_constructor_of(
            vm,
            realm,
            new_target,
            Intrinsics::map_prototype,
            |defer_gc, prototype| Map::new(defer_gc, vm, realm, prototype),
        )
    }

    // 24.1.2.1 Map.groupBy ( items, callbackfn ), https://tc39.es/ecma262/#sec-map.groupby
    fn group_by(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let items = vm.argument(0);
        let callback_function = vm.argument(1);

        // 1. Let groups be ? GroupBy(items, callbackfn, zero).
        let groups = ValueKeyedGroups::collect(vm, items, callback_function)?;

        // 2. Let map be ! Construct(%Map%).
        let map = Map::create(vm, realm);

        // 3. For each Record { [[Key]], [[Elements]] } g of groups, do
        for (index, group_elements) in groups.elements.iter().enumerate() {
            // a. Let elements be CreateArrayFromList(g.[[Elements]]).
            let elements = Array::create_from_list(vm, realm, group_elements);

            // b. Let entry be the Record { [[Key]]: g.[[Key]], [[Value]]: elements }.
            // c. Append entry to map.[[MapData]].
            map.map_set(
                vm,
                groups.keys.get(index).expect("the group exists"),
                Value::from_object(elements),
            );
        }

        // 4. Return map.
        Ok(Value::from_object(map))
    }
}
