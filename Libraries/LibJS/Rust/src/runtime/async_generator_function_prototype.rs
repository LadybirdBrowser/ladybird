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

define_prototype!(AsyncGeneratorFunctionPrototype, prototype: |_, realm| realm.function_prototype());

impl AsyncGeneratorFunctionPrototype {
    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // The constructor cannot be set at this point since it has not been initialized.

        // 27.4.3.2 AsyncGeneratorFunction.prototype.prototype, https://tc39.es/ecma262/#sec-asyncgeneratorfunction-prototype-prototype
        object.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(realm.intrinsics().async_generator_prototype()),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        // 27.4.3.3 AsyncGeneratorFunction.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-asyncgeneratorfunction-prototype-tostringtag
        object.define_to_string_tag(vm, "AsyncGeneratorFunction");
    }
}
