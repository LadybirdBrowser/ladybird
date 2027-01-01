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
use crate::runtime::intrinsics::PrimitiveWrapper;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, allocate_object};
use crate::runtime::realm::Realm;
use crate::runtime::symbol::Symbol;

/// A Symbol object, whose [[SymbolData]] is `symbol`.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "SymbolObject")]
pub struct SymbolObject {
    base: Object,
    #[snapshot("[[SymbolData]]")]
    symbol: Gc<Symbol>,
}

define_cell!(SymbolObject, Object, extends: [Object]);

impl SymbolObject {
    pub fn create(vm: &Vm, realm: Gc<Realm>, primitive_symbol: Gc<Symbol>) -> Gc<SymbolObject> {
        let shape = realm.intrinsics().wrapper_shape(vm, PrimitiveWrapper::Symbol);
        allocate_object(vm, |_| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            symbol: primitive_symbol,
        })
    }

    pub fn primitive_symbol(&self) -> Gc<Symbol> {
        self.symbol
    }
}
