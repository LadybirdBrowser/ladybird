/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::{Utf16FlyString, Utf16String};

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::object::define_prototype;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::realm::Realm;

define_prototype!(SuppressedErrorPrototype, prototype: |vm, realm| realm.intrinsics().error_prototype(vm));

impl SuppressedErrorPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        let attributes = PropertyAttributes::new(Attribute::WRITABLE | Attribute::CONFIGURABLE);
        object.define_direct_property(
            vm,
            &NAMES.name,
            Value::from_string(PrimitiveString::create_from_fly_string(
                vm,
                &Utf16FlyString::from_utf8("SuppressedError"),
            )),
            attributes,
        );
        object.define_direct_property(
            vm,
            &NAMES.message,
            Value::from_string(PrimitiveString::create(vm, Utf16String::default())),
            attributes,
        );
    }
}
