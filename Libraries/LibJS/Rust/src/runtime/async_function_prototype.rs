/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::runtime::object::define_prototype;
use crate::runtime::realm::Realm;

define_prototype!(AsyncFunctionPrototype, prototype: |_, realm| realm.function_prototype());

impl AsyncFunctionPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        // 27.7.3.2 AsyncFunction.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-async-function-prototype-properties-toStringTag
        object.define_to_string_tag(vm, "AsyncFunction");
    }
}
