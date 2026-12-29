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
use crate::runtime::array_iterator::ArrayIterator;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::property_attributes::{Attribute, PropertyAttributes};
use crate::runtime::prototype_object::typed_this_value;
use crate::runtime::realm::Realm;

define_prototype!(ArrayIteratorPrototype, prototype: |vm, realm| realm.intrinsics().iterator_prototype(vm));

impl ArrayIteratorPrototype {
    fn initialize(object: &Object, vm: &Vm, realm: Gc<Realm>) {
        object.define_native_function(
            vm,
            realm,
            &NAMES.next,
            raw_native!(ArrayIteratorPrototype::next),
            0,
            PropertyAttributes::new(Attribute::CONFIGURABLE | Attribute::WRITABLE),
            Some(Builtin::ArrayIteratorPrototypeNext),
        );

        // 23.1.5.2.2 %ArrayIteratorPrototype% [ @@toStringTag ], https://tc39.es/ecma262/#sec-%arrayiteratorprototype%-@@tostringtag
        object.define_to_string_tag(vm, "Array Iterator");
    }

    // 23.1.5.2.1 %ArrayIteratorPrototype%.next ( ), https://tc39.es/ecma262/#sec-%arrayiteratorprototype%.next
    fn next(vm: &Vm) -> ThrowCompletionOr<Value> {
        let iterator = typed_this_value::<ArrayIterator>(vm, "ArrayIterator")?;

        let mut value = Value::UNDEFINED;
        let mut done = false;
        iterator.next(vm, &mut done, &mut value)?;

        let realm = vm.current_realm().expect("a builtin runs in a realm");
        Ok(Value::from_object(create_iterator_result_object(
            vm, realm, value, done,
        )))
    }
}
