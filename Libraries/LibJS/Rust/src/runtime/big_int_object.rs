/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::runtime::big_int::BigInt;
use crate::runtime::intrinsics::PrimitiveWrapper;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, allocate_object};
use crate::runtime::realm::Realm;

/// A BigInt object, whose [[BigIntData]] is `bigint`.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "BigIntObject")]
pub struct BigIntObject {
    base: Object,
    #[snapshot("[[BigIntData]]")]
    bigint: Gc<BigInt>,
}

define_cell!(BigIntObject, Object, extends: [Object]);

impl BigIntObject {
    pub fn create(vm: &Vm, realm: Gc<Realm>, bigint: Gc<BigInt>) -> Gc<BigIntObject> {
        let shape = realm.intrinsics().wrapper_shape(vm, PrimitiveWrapper::BigInt);
        allocate_object(vm, |_| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            bigint,
        })
    }

    pub fn bigint(&self) -> Gc<BigInt> {
        self.bigint
    }
}
