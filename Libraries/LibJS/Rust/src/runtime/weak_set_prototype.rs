/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::layout_forward::RawNativeFunctionPointer;
use crate::runtime::abstract_operations::{can_be_held_weakly, preserve_identity_of_value_held_weakly};
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};
use crate::runtime::weak_set::WeakSet;

/// %WeakSet.prototype.add%, which JIT code calls through a runtime helper.
pub(crate) static ADD_FUNCTION: RawNativeFunctionPointer = raw_native!(WeakSetPrototype::add);
/// %WeakSet.prototype.has%, which JIT code calls through a runtime helper.
pub(crate) static HAS_FUNCTION: RawNativeFunctionPointer = raw_native!(WeakSetPrototype::has);

define_prototype!(WeakSetPrototype);

fn typed_this_weak_set(vm: &Vm) -> ThrowCompletionOr<Gc<WeakSet>> {
    typed_this_object::<WeakSet>(vm, "WeakSet")
}

impl WeakSetPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("add", ADD_FUNCTION, 1),
                method("delete", raw_native!(WeakSetPrototype::delete_), 1),
                method("has", HAS_FUNCTION, 1),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().weak_set_constructor(vm))
                }),
                // 24.4.3.5 WeakSet.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-weakset.prototype-@@tostringtag
                string("@@toStringTag", "WeakSet"),
            ]),
        );
    }

    // 24.4.3.1 WeakSet.prototype.add ( value ), https://tc39.es/ecma262/#sec-weakset.prototype.add
    fn add(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Perform ? RequireInternalSlot(S, [[WeakSetData]]).
        let weak_set = typed_this_weak_set(vm)?;

        // 3. If CanBeHeldWeakly(value) is false, throw a TypeError exception.
        if !can_be_held_weakly(value) {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::CannotBeHeldWeakly, &[&value]);
        }

        // 4. For each element e of S.[[WeakSetData]], do
        //     a. If e is not empty and SameValue(e, value) is true, then
        //         i. Return S.
        // 5. Append value to S.[[WeakSetData]].
        preserve_identity_of_value_held_weakly(value);
        weak_set.weak_set_add(vm, value.as_cell());

        // 6. Return S.
        Ok(Value::from_object(weak_set))
    }

    // 24.4.3.3 WeakSet.prototype.delete ( value ), https://tc39.es/ecma262/#sec-weakset.prototype.delete
    fn delete_(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Perform ? RequireInternalSlot(S, [[WeakSetData]]).
        let weak_set = typed_this_weak_set(vm)?;

        // 3. If CanBeHeldWeakly(value) is false, return false.
        if !can_be_held_weakly(value) {
            return Ok(Value::FALSE);
        }

        // 4. For each element e of S.[[WeakSetData]], do
        //     a. If e is not empty and SameValue(e, value) is true, then
        //         i. Replace the element of S.[[WeakSetData]] whose value is e with an element whose value is empty.
        //         ii. Return true.
        // 5. Return false.
        Ok(Value::from_bool(weak_set.weak_set_remove(vm, value.as_cell())))
    }

    // 24.4.3.4 WeakSet.prototype.has ( value ), https://tc39.es/ecma262/#sec-weakset.prototype.has
    fn has(vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let S be the this value.
        // 2. Perform ? RequireInternalSlot(S, [[WeakSetData]]).
        let weak_set = typed_this_weak_set(vm)?;

        // 3. If CanBeHeldWeakly(value) is false, return false.
        if !can_be_held_weakly(value) {
            return Ok(Value::FALSE);
        }

        // 4. For each element e of S.[[WeakSetData]], do
        //     a. If e is not empty and SameValue(e, value) is true, return true.
        if weak_set.weak_set_has(value.as_cell()) {
            return Ok(Value::TRUE);
        }

        // 5. Return false.
        Ok(Value::FALSE)
    }
}
