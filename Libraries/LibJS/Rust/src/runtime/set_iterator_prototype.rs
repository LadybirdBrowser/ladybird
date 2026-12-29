/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libjs_abi::Builtin;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::prototype_object::typed_this_value;
use crate::runtime::realm::Realm;
use crate::runtime::set_iterator::SetIterator;

/// %SetIteratorPrototype%.
#[repr(C)]
#[derive(Trace)]
pub struct SetIteratorPrototype {
    base: Object,
}

define_object_class!(SetIteratorPrototype, extends: [Object], methods: {
    initialize: SetIteratorPrototype::initialize,
    ..ORDINARY_OBJECT_METHODS
});

impl SetIteratorPrototype {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<SetIteratorPrototype> {
        realm.create_prototype_object(vm, |_| SetIteratorPrototype {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().iterator_prototype(vm)),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        object.define_native_function(
            vm,
            realm,
            &NAMES.next,
            raw_native!(SetIteratorPrototype::next),
            0,
            PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::WRITABLE),
            Some(Builtin::SetIteratorPrototypeNext),
        );

        // 24.2.5.2.2 %SetIteratorPrototype% [ @@toStringTag ], https://tc39.es/ecma262/#sec-%setiteratorprototype%-@@tostringtag
        object.define_to_string_tag(vm, "Set Iterator");
    }

    // 24.2.5.2.1 %SetIteratorPrototype%.next ( ), https://tc39.es/ecma262/#sec-%setiteratorprototype%.next
    fn next(vm: &Vm) -> ThrowCompletionOr<Value> {
        let iterator = typed_this_value::<SetIterator>(vm, "SetIterator")?;

        let mut value = Value::UNDEFINED;
        let mut done = false;
        iterator.next(vm, &mut done, &mut value)?;

        let realm = vm.current_realm().expect("a builtin runs in a realm");
        Ok(Value::from_object(create_iterator_result_object(
            vm, realm, value, done,
        )))
    }
}
