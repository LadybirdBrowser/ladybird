/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::object::{
    MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, allocate_object, define_object_class,
};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::realm::Realm;

/// An object with an [[IsRawJSON]] internal slot, which JSON.rawJSON creates.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "RawJSONObject")]
pub struct RawJSONObject {
    base: Object,
    /// OPTIMIZATION: The only named property is "rawJSON".
    #[gc(untraced = "the object traces its inline named storage")]
    #[snapshot(made_again = "a loaded object has its properties outside of the cell", init = [const { Cell::new(Value::UNDEFINED) }; 1])]
    inline_named_storage: [Cell<Value>; 1],
}

// NB: The inline named storage of an object comes right after its Object.
const _: () = assert!(core::mem::offset_of!(RawJSONObject, inline_named_storage) == size_of::<Object>());

define_object_class!(RawJSONObject, extends: [Object], methods: {
    // NB: The [[IsRawJSON]] internal slot holds nothing, so the object has no field for it.
    has_internal_slots: Some(true),
    ..ORDINARY_OBJECT_METHODS
});

impl RawJSONObject {
    /// The sole property is frozen, so it always occupies the first named slot.
    pub(super) fn raw_json(&self) -> Gc<PrimitiveString> {
        self.base.get_direct(0).as_string()
    }

    pub(super) fn create(vm: &Vm, realm: Gc<Realm>, text: Gc<PrimitiveString>) -> Gc<RawJSONObject> {
        // OPTIMIZATION: The object always has a null prototype and a single frozen
        //               enumerable property. No code can see the intermediate states.
        let shape = realm.intrinsics().raw_json_object_shape(vm);
        let base = Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No);
        base.inline_named_capacity.set(1);
        let object = allocate_object(vm, |_| RawJSONObject {
            base,
            inline_named_storage: [Cell::new(Value::UNDEFINED)],
        });
        object.initialize_direct(0, Value::from_string(text));
        object.set_non_extensible(vm);
        object
    }
}
