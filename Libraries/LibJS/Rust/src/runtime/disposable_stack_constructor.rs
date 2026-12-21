/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::ordinary_create_from_constructor_of;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::disposable_stack::DisposableStack;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::native_function::{NativeFunction, define_native_function_class};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::realm::Realm;

#[repr(C)]
#[derive(Trace)]
pub struct DisposableStackConstructor {
    base: NativeFunction,
}

define_native_function_class!(
    DisposableStackConstructor,
    initialize: DisposableStackConstructor::initialize,
    call: DisposableStackConstructor::call,
    construct: DisposableStackConstructor::construct
);

impl DisposableStackConstructor {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<DisposableStackConstructor> {
        realm.create_object(vm, |_| DisposableStackConstructor {
            base: NativeFunction::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                realm.function_prototype(),
                Some(NAMES.DisposableStack.as_string().clone()),
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // 27.3.2.1 DisposableStack.prototype, https://tc39.es/ecma262/#sec-disposablestack.prototype
        object.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(realm.intrinsics().disposable_stack_prototype(vm)),
            PropertyAttributes::new(0),
        );

        object.define_direct_property(
            vm,
            &NAMES.length,
            Value::from_i32(0),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }

    // 27.3.1.1 DisposableStack ( ), https://tc39.es/ecma262/#sec-disposablestack
    fn call(_: &NativeFunction, vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::ConstructorWithoutNew,
            &[&NAMES.DisposableStack],
        )
    }

    // 27.3.1.1 DisposableStack ( ), https://tc39.es/ecma262/#sec-disposablestack
    fn construct(_: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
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
