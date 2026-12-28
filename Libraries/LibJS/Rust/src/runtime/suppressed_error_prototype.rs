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

define_prototype!(SuppressedErrorPrototype, prototype: |vm, realm| realm.intrinsics().error_prototype(vm));

impl SuppressedErrorPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                string("name", "SuppressedError").with_attributes(Attribute::WRITABLE | Attribute::CONFIGURABLE),
                string("message", "").with_attributes(Attribute::WRITABLE | Attribute::CONFIGURABLE),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().suppressed_error_constructor(vm))
                }),
            ]),
        );
    }
}
