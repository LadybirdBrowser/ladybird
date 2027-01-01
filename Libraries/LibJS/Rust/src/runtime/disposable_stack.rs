/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::Member;
use crate::layout::object::Object;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::realm::Realm;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace, Snapshot)]
pub enum DisposableState {
    Pending,
    Disposed,
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "DisposableStack")]
pub struct DisposableStack {
    base: Object,
    #[snapshot("[[DisposableState]]")]
    disposable_state: Cell<DisposableState>,
    #[snapshot("[[DisposeCapability]]")]
    pub(super) disposable_resource_stack: Member<DisposableResourceStack>,
}

define_cell!(DisposableStack, Object, extends: [Object]);

impl DisposableStack {
    pub fn new(
        _: &DeferGc<'_>,
        vm: &Vm,
        realm: Gc<Realm>,
        prototype: Gc<Object>,
        disposable_resource_stack: Gc<DisposableResourceStack>,
    ) -> DisposableStack {
        DisposableStack {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            disposable_state: Cell::new(DisposableState::Pending),
            disposable_resource_stack: Member::new(disposable_resource_stack),
        }
    }

    pub fn disposable_state(&self) -> DisposableState {
        self.disposable_state.get()
    }

    pub fn set_disposed(&self) {
        self.disposable_state.set(DisposableState::Disposed);
    }
}
