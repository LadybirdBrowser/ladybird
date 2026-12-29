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
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::realm::Realm;

/// %AsyncFunction.prototype%.
#[repr(C)]
#[derive(Trace)]
pub struct AsyncFunctionPrototype {
    base: Object,
}

define_object_class!(AsyncFunctionPrototype, extends: [Object], methods: {
    initialize: AsyncFunctionPrototype::initialize,
    ..ORDINARY_OBJECT_METHODS
});

impl AsyncFunctionPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<AsyncFunctionPrototype> {
        realm.create_prototype_object(vm, |_| AsyncFunctionPrototype {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.function_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        // 27.7.3.2 AsyncFunction.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-async-function-prototype-properties-toStringTag
        object.define_to_string_tag(vm, "AsyncFunction");
    }
}
