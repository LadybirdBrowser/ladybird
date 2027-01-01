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
use crate::layout::member::NullableMember;
use crate::layout::object::Object;
use crate::runtime::disposable_resource_stack::DisposableResourceStack;
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::realm::Realm;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace, Snapshot)]
pub enum AsyncDisposableState {
    Pending,
    Disposed,
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "AsyncDisposableStack")]
pub struct AsyncDisposableStack {
    base: Object,
    #[snapshot("[[AsyncDisposableState]]")]
    async_disposable_state: Cell<AsyncDisposableState>,
    #[snapshot("[[DisposeCapability]]")]
    pub(super) disposable_resource_stack: NullableMember<DisposableResourceStack>,
}

define_cell!(AsyncDisposableStack, Object, extends: [Object]);

impl AsyncDisposableStack {
    pub fn new(
        _: &DeferGc<'_>,
        vm: &Vm,
        realm: Gc<Realm>,
        prototype: Gc<Object>,
        disposable_resource_stack: Gc<DisposableResourceStack>,
    ) -> AsyncDisposableStack {
        AsyncDisposableStack {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            async_disposable_state: Cell::new(AsyncDisposableState::Pending),
            disposable_resource_stack: NullableMember::new(Some(disposable_resource_stack)),
        }
    }

    pub fn async_disposable_state(&self) -> AsyncDisposableState {
        self.async_disposable_state.get()
    }

    pub(super) fn disposable_resource_stack(&self) -> Gc<DisposableResourceStack> {
        self.disposable_resource_stack
            .get()
            .expect("a pending stack has a resource list")
    }

    pub fn set_disposed(&self) {
        self.async_disposable_state.set(AsyncDisposableState::Disposed);
    }
}
