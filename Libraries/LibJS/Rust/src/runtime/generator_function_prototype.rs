/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16FlyString;
use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;

/// %GeneratorFunction.prototype%.
#[repr(C)]
#[derive(Trace)]
pub struct GeneratorFunctionPrototype {
    base: Object,
}

define_object_class!(GeneratorFunctionPrototype, extends: [Object], methods: {
    initialize: GeneratorFunctionPrototype::initialize,
    ..ORDINARY_OBJECT_METHODS
});

impl GeneratorFunctionPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<GeneratorFunctionPrototype> {
        realm.create_prototype_object(vm, |_| GeneratorFunctionPrototype {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.function_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        // 27.3.3.2 GeneratorFunction.prototype.prototype, https://tc39.es/ecma262/#sec-generatorfunction.prototype.prototype
        object.define_direct_property(
            vm,
            &NAMES.prototype,
            Value::from_object(realm.intrinsics().generator_prototype()),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );

        // 27.3.3.3 GeneratorFunction.prototype [ @@toStringTag ], https://tc39.es/ecma262/#sec-generatorfunction.prototype-@@tostringtag
        object.define_direct_property(
            vm,
            &PropertyKey::from(vm.well_known_symbols().to_string_tag),
            Value::from_string(PrimitiveString::create_from_fly_string(
                vm,
                &Utf16FlyString::from_utf8("GeneratorFunction"),
            )),
            PropertyAttributes::new(Attribute::CONFIGURABLE),
        );
    }
}
