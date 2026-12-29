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
use crate::runtime::async_disposable_stack::AsyncDisposableStack;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;

define_constructor!(AsyncDisposableStackConstructor, AsyncDisposableStack);

impl AsyncDisposableStackConstructor {
    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // 27.4.2.1 AsyncDisposableStack.prototype, https://tc39.es/ecma262/#sec-asyncdisposablestack.prototype
        object.define_constructor_prototype(vm, realm.intrinsics().async_disposable_stack_prototype(vm));

        object.define_function_length(vm, 0);
    }

    // 27.4.1.1 AsyncDisposableStack ( ), https://tc39.es/ecma262/#sec-asyncdisposablestack
    fn call(_: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ConstructorWithoutNew,
            &[&NAMES.AsyncDisposableStack],
        )
    }

    // 27.4.1.1 AsyncDisposableStack ( ), https://tc39.es/ecma262/#sec-asyncdisposablestack
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        let realm = vm.current_realm().expect("a constructor runs in a realm");

        // 2. Let asyncDisposableStack be ? OrdinaryCreateFromConstructor(NewTarget, "%AsyncDisposableStack.prototype%", « [[AsyncDisposableState]], [[DisposableResourceStack]] »).
        // 3. Set asyncDisposableStack.[[AsyncDisposableState]] to pending.
        // 4. Set asyncDisposableStack.[[DisposableResourceStack]] to a new empty List.
        let async_disposable_stack = ordinary_create_from_constructor_of(
            vm,
            realm,
            new_target,
            Intrinsics::async_disposable_stack_prototype,
            |defer_gc, prototype| {
                AsyncDisposableStack::new(defer_gc, vm, realm, prototype, DisposableResourceStack::create(vm))
            },
        )?;

        // 5. Return asyncDisposableStack.
        Ok(async_disposable_stack.upcast())
    }
}
