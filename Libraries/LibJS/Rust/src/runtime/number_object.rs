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

/// A Number object, whose [[NumberData]] is `value`.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "NumberObject")]
pub struct NumberObject {
    base: Object,
    #[snapshot("[[NumberData]]")]
    value: Cell<f64>,
}

define_cell!(NumberObject, Object, extends: [Object]);

impl NumberObject {
    /// A NumberObject with `prototype`, for `class`, which is NumberObject or a class that extends it.
    pub fn new(vm: &Vm, realm: Gc<Realm>, class: &'static Class, value: f64, prototype: Gc<Object>) -> NumberObject {
        NumberObject {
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

    pub fn create(vm: &Vm, realm: Gc<Realm>, value: f64) -> Gc<NumberObject> {
        let shape = realm.intrinsics().wrapper_shape(vm, PrimitiveWrapper::Number);
        allocate_object(vm, |_| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            value: Cell::new(value),
        })
    }

    pub fn number(&self) -> f64 {
        self.value.get()
    }
}
