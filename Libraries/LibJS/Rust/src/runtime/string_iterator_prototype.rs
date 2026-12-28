/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_abi::Builtin;

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::iterator::create_iterator_result_of_step;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::prototype_object::typed_this_value;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{method, static_property_table, string};
use crate::runtime::string_iterator::StringIterator;

define_prototype!(StringIteratorPrototype, prototype: |vm, realm| realm.intrinsics().iterator_prototype(vm));

impl StringIteratorPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("next", raw_native!(StringIteratorPrototype::next), 0)
                    .with_builtin(Builtin::StringIteratorPrototypeNext),
                // 22.1.5.1.2 %StringIteratorPrototype% [ @@toStringTag ], https://tc39.es/ecma262/#sec-%stringiteratorprototype%-@@tostringtag
                string("@@toStringTag", "String Iterator"),
            ]),
        );
    }

    // 22.1.5.1.1 %StringIteratorPrototype%.next ( ), https://tc39.es/ecma262/#sec-%stringiteratorprototype%.next
    fn next(vm: &Vm) -> ThrowCompletionOr<Value> {
        let iterator = typed_this_value::<StringIterator>(vm, "StringIterator")?;

        Ok(create_iterator_result_of_step(vm, iterator.step(vm)))
    }
}
