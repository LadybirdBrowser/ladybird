/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, method, static_property_table, string};
use crate::runtime::weak_ref::WeakRef;

define_prototype!(WeakRefPrototype);

impl WeakRefPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                method("deref", raw_native!(WeakRefPrototype::deref), 0),
                intrinsic("constructor", |vm, realm| {
                    Value::from_object(realm.intrinsics().weak_ref_constructor(vm))
                }),
                string("@@toStringTag", "WeakRef"),
            ]),
        );
    }

    // 26.1.3.2 WeakRef.prototype.deref ( ), https://tc39.es/ecma262/#sec-weak-ref.prototype.deref
    fn deref(vm: &Vm) -> ThrowCompletionOr<Value> {
        // 1. Let weakRef be the this value.
        // 2. Perform ? RequireInternalSlot(weakRef, [[WeakRefTarget]]).
        let weak_ref = typed_this_object::<WeakRef>(vm, "WeakRef")?;

        // 3. Return WeakRefDeref(weakRef).
        let value = weak_ref.deref_target(vm);
        if value.is_empty() {
            return Ok(Value::UNDEFINED);
        }
        Ok(value)
    }
}
