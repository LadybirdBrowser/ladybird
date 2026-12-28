/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Temporal namespace object.

use libgc_api::Trace;

use crate::gc::class::{GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, define_object_class};
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{intrinsic, static_property_table, string};
use crate::runtime::temporal::now::Now;

// 1 The Temporal Object, https://tc39.es/proposal-temporal/#sec-temporal-objects
#[repr(C)]
#[derive(Trace)]
pub struct Temporal {
    base: Object,
}

define_object_class!(Temporal, extends: [Object], methods: {
    initialize: Temporal::initialize,
    ..ORDINARY_OBJECT_METHODS
});

impl Temporal {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Temporal> {
        realm.create_object(vm, |_| Temporal {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.object_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
        })
    }

    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 1.1.1 Temporal [ %Symbol.toStringTag% ], https://tc39.es/proposal-temporal/#sec-temporal-%symbol.tostringtag%
                string("@@toStringTag", "Temporal"),
                intrinsic("Now", |vm, realm| { Value::from_object(Now::create(vm, realm)) }),
                intrinsic("Duration", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_duration_constructor(vm))
                }),
                intrinsic("Instant", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_instant_constructor(vm))
                }),
                intrinsic("PlainDate", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_plain_date_constructor(vm))
                }),
                intrinsic("PlainDateTime", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_plain_date_time_constructor(vm))
                }),
                intrinsic("PlainMonthDay", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_plain_month_day_constructor(vm))
                }),
                intrinsic("PlainTime", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_plain_time_constructor(vm))
                }),
                intrinsic("PlainYearMonth", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_plain_year_month_constructor(vm))
                }),
                intrinsic("ZonedDateTime", |vm, realm| {
                    Value::from_object(realm.intrinsics().temporal_zoned_date_time_constructor(vm))
                }),
            ]),
        );
    }
}
