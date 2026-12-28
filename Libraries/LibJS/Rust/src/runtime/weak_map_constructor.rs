/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{call_function_object, ordinary_create_from_constructor_of};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::add_entries_from_iterable;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{length, prototype, static_property_table, string};
use crate::runtime::weak_map::WeakMap;

define_constructor!(WeakMapConstructor, WeakMap, requires_new: "WeakMap");

impl WeakMapConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 24.3.2.1 WeakMap.prototype, https://tc39.es/ecma262/#sec-weakmap.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().weak_map_prototype(vm)) }),
                length(0),
                string("name", "WeakMap"),
            ]),
        );
    }

    /// Steps 2 and 3 of `new WeakMap(iterable)` with NewTarget, in the realm of the constructor.
    pub(crate) fn create_weak_map(
        vm: &Vm,
        realm: Gc<Realm>,
        new_target: Gc<FunctionObject>,
    ) -> ThrowCompletionOr<Gc<WeakMap>> {
        // 2. Let map be ? OrdinaryCreateFromConstructor(NewTarget, "%WeakMap.prototype%", « [[WeakMapData]] »).
        // 3. Set map.[[WeakMapData]] to a new empty List.
        ordinary_create_from_constructor_of(
            vm,
            realm,
            new_target,
            Intrinsics::weak_map_prototype,
            |defer_gc, prototype| WeakMap::new(defer_gc, vm, realm, prototype),
        )
    }

    // 24.3.1.1 WeakMap ( [ iterable ] ), https://tc39.es/ecma262/#sec-weakmap-iterable
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("a constructor runs in a realm");
        let iterable = vm.argument(0);

        let map = Self::create_weak_map(vm, realm, new_target)?;

        // 4. If iterable is either undefined or null, return map.
        if iterable.is_nullish() {
            return Ok(map.upcast());
        }

        // 5. Let adder be ? Get(map, "set").
        let adder = map.get(vm, &NAMES.set)?;

        // 6. If IsCallable(adder) is false, throw a TypeError exception.
        if !adder.is_function() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::NotAFunction,
                &[&"'set' property of WeakMap"],
            );
        }
        let adder = adder.as_function();

        // 7. Return ? AddEntriesFromIterable(map, iterable, adder).
        add_entries_from_iterable(vm, iterable, |key, value| {
            call_function_object(vm, adder, Value::from_object(map), &[key, value]).map(drop)
        })?;

        Ok(map.upcast())
    }
}
