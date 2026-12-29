/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::object::define_prototype;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::realm::Realm;

define_prototype!(GeneratorFunctionPrototype, prototype: |_, realm| realm.function_prototype());

impl GeneratorFunctionPrototype {
    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // 27.3.3.2 GeneratorFunction.prototype.prototype, https://tc39.es/ecma262/#sec-generatorfunction.prototype.prototype
        object.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(realm.intrinsics().generator_prototype()),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        // 27.3.3.3 GeneratorFunction.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-generatorfunction.prototype-@@tostringtag
        object.define_to_string_tag(vm, "GeneratorFunction");
    }
}
