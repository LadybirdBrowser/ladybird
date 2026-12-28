/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gc::class::GcCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::get_prototype_from_constructor;
use crate::runtime::boolean_object::BooleanObject;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{length, prototype, static_property_table, string};

define_constructor!(BooleanConstructor, Boolean);

impl BooleanConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 20.3.2.1 Boolean.prototype, https://tc39.es/ecma262/#sec-boolean.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().boolean_prototype(vm)) }),
                length(1),
                string("name", "Boolean"),
            ]),
        );
    }

    // 20.3.1.1 Boolean ( value ), https://tc39.es/ecma262/#sec-boolean-constructor-boolean-value
    #[allow(clippy::unnecessary_wraps, reason = "[[Call]] can throw for other functions")]
    fn call(_: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);

        // 1. Let b be ToBoolean(value).
        let b = value.to_boolean();

        // 2. If NewTarget is undefined, return b.
        Ok(Value::from_bool(b))
    }

    // 20.3.1.1 Boolean ( value ), https://tc39.es/ecma262/#sec-boolean-constructor-boolean-value
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a constructor runs in a realm");
        let value = vm.argument(0);

        // 1. Let b be ToBoolean(value).
        let b = value.to_boolean();

        // 3. Let O be ? OrdinaryCreateFromConstructor(NewTarget, "%Boolean.prototype%", « [[BooleanData]] »).
        // 4. Set O.[[BooleanData]] to b.
        // 5. Return O.
        let prototype = get_prototype_from_constructor(vm, new_target, Intrinsics::boolean_prototype)?;
        Ok(realm
            .create_object(vm, |_| {
                BooleanObject::new(vm, realm, BooleanObject::CLASS, b, prototype)
            })
            .upcast())
    }
}
