/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::object::define_prototype;
use crate::runtime::property_attributes::Attribute;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, static_property_table, string};

define_prototype!(GeneratorFunctionPrototype, prototype: |_, realm| realm.function_prototype());

impl GeneratorFunctionPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 27.3.3.2 GeneratorFunction.prototype.prototype, https://tc39.es/ecma262/#sec-generatorfunction.prototype.prototype
                intrinsic("prototype", |_vm, realm| {
                    Value::from_object(realm.intrinsics().generator_prototype())
                })
                .with_attributes(Attribute::CONFIGURABLE),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().generator_function_constructor(vm))
                })
                .with_attributes(Attribute::CONFIGURABLE),
                // 27.3.3.3 GeneratorFunction.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-generatorfunction.prototype-@@tostringtag
                string("@@toStringTag", "GeneratorFunction"),
            ]),
        );
    }
}
