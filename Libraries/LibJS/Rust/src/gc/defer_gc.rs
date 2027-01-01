/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

use super::heap::Heap;
use crate::interpreter::vm::Vm;

/// Keeps the heap from collecting garbage while it lives.
pub struct DeferGc<'heap>(&'heap Heap);

impl<'heap> DeferGc<'heap> {
    #[inline]
    pub(crate) fn new(vm: &'heap Vm) -> Self {
        Self::of_heap(vm.heap())
    }

    /// Runs `body` while nothing collects garbage, so that what it holds by value needs no root.
    pub fn scope<R>(vm: &Vm, body: impl FnOnce(&DeferGc<'_>) -> R) -> R {
        body(&DeferGc::new(vm))
    }

    /// Like scope(), but nothing collects garbage any more once `body` has failed, which may leave cells behind that
    /// cannot be traced. The agent has to end then.
    pub fn scope_that_a_failure_never_ends<R, E>(
        vm: &Vm,
        body: impl FnOnce(&DeferGc<'_>) -> Result<R, E>,
    ) -> Result<R, E> {
        let defer_gc = DeferGc::new(vm);
        let result = body(&defer_gc);
        if result.is_err() {
            core::mem::forget(defer_gc);
        }
        result
    }

    #[inline]
    pub(super) fn of_heap(heap: &'heap Heap) -> Self {
        heap.defer_gc();
        Self(heap)
    }

    /// Ends the deferral without collecting garbage now. A collection that came due runs with the next allocation.
    pub(crate) fn end_without_collecting(self) {
        self.0.undefer_gc_without_collecting();
        core::mem::forget(self);
    }

    /// Ties `value`, whose cells only this deferral keeps alive, to the deferral.
    pub fn cover<T>(&self, value: T) -> Deferred<'_, T> {
        Deferred {
            value,
            _defer_gc: PhantomData,
        }
    }
}

impl Drop for DeferGc<'_> {
    #[inline]
    fn drop(&mut self) {
        self.0.undefer_gc();
    }
}

/// A value whose cells nothing keeps alive but a deferral, such as cells in a Vec that nothing traces yet. It cannot
/// outlive the deferral.
pub struct Deferred<'d, T> {
    value: T,
    _defer_gc: PhantomData<&'d ()>,
}

impl<T> Deferred<'_, T> {
    /// Gives up the value, for moving it where the collector finds its cells.
    pub fn into_inner(self) -> T {
        self.value
    }
}

impl<T> Deref for Deferred<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Deferred<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}
