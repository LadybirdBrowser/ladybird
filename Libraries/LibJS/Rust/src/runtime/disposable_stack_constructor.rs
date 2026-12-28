/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::ordinary_create_from_constructor_of;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::disposable_stack::DisposableStack;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{length, prototype, static_property_table, string};

define_constructor!(DisposableStackConstructor, DisposableStack, requires_new: "DisposableStack");

impl DisposableStackConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 27.3.2.1 DisposableStack.prototype, https://tc39.es/ecma262/#sec-disposablestack.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().disposable_stack_prototype(vm)) }),
                length(0),
                string("name", "DisposableStack"),
            ]),
        );
    }

    // 27.3.1.1 DisposableStack ( ), https://tc39.es/ecma262/#sec-disposablestack
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("a constructor runs in a realm");

        // 2. Let disposableStack be ? OrdinaryCreateFromConstructor(NewTarget, "%DisposableStack.prototype%", « [[DisposableState]], [[DisposableResourceStack]] »).
        // 3. Set disposableStack.[[DisposableState]] to pending.
        // 4. Set disposableStack.[[DisposableResourceStack]] to a new empty List.
        let disposable_stack = ordinary_create_from_constructor_of(
            vm,
            realm,
            new_target,
            Intrinsics::disposable_stack_prototype,
            |defer_gc, prototype| {
                DisposableStack::new(defer_gc, vm, realm, prototype, DisposableResourceStack::create(vm))
            },
        )?;

        // 5. Return disposableStack.
        Ok(disposable_stack.upcast())
    }
}
