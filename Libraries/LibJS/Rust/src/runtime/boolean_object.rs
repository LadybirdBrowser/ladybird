/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{Class, GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::runtime::intrinsics::PrimitiveWrapper;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, allocate_object};
use crate::runtime::realm::Realm;

/// A Boolean object, whose [[BooleanData]] is `value`.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "BooleanObject")]
pub struct BooleanObject {
    base: Object,
    #[snapshot("[[BooleanData]]")]
    value: Cell<bool>,
}

define_cell!(BooleanObject, Object, extends: [Object]);

impl BooleanObject {
    /// A BooleanObject with `prototype`, for `class`, which is BooleanObject or a class that extends it.
    pub fn new(vm: &Vm, realm: Gc<Realm>, class: &'static Class, value: bool, prototype: Gc<Object>) -> BooleanObject {
        BooleanObject {
            base: Object::new_with_prototype(
                vm,
                class,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            value: Cell::new(value),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, value: bool) -> Gc<BooleanObject> {
        let shape = realm.intrinsics().wrapper_shape(vm, PrimitiveWrapper::Boolean);
        allocate_object(vm, |_| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            value: Cell::new(value),
        })
    }

    pub fn boolean(&self) -> bool {
        self.value.get()
    }
}
