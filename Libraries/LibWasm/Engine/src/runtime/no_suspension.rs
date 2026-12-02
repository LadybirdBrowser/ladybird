/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What stands in for suspension.rs where calls into WebAssembly cannot be suspended: every host function runs on the
//! stack that calls it, none may suspend its caller, and no suspendable call starts.

use super::heap::Visitor;
use super::{CANNOT_SUSPEND, FunctionAddress, STACK_RESERVE, Store, Trap, Value, interpreter};
use core::cell::Cell;
use core::marker::PhantomData;

/// No suspendable call can start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoStack;

/// How far a suspendable call got.
pub enum Progress {
    /// The call ended, with its results or the trap that ended it.
    Finished(Result<Vec<Value>, Trap>),
    /// A host function suspended the call, which is in the slot it was started or resumed with.
    Suspended,
}

/// Where a call is while it is suspended, which none ever is.
// The slot that holds a call is neither Send nor Sync, so this one is neither.
#[derive(Default)]
pub struct SuspendedCallSlot(PhantomData<Cell<*mut ()>>);

impl SuspendedCallSlot {
    /// Visits nothing, since no slot holds a call.
    ///
    /// # Safety
    ///
    /// This is always safe to call.
    pub unsafe fn trace(&self, _: &Visitor) {}

    /// Abandons nothing, since no slot holds a call.
    pub fn abandon(&self) {}
}

impl Store {
    /// Starts no call, since none can be suspended.
    pub fn invoke_suspendable(
        &mut self,
        _: FunctionAddress,
        _: &[Value],
        _: &SuspendedCallSlot,
    ) -> Result<Progress, NoStack> {
        Err(NoStack)
    }

    /// Panics, since no slot holds a call to resume.
    pub fn resume(&mut self, _: &SuspendedCallSlot, _: Result<Vec<Value>, Trap>) -> Progress {
        panic!("the slot holds a suspended call");
    }

    /// Whether the host function that is being called may suspend the call into WebAssembly that called it.
    pub fn can_suspend(&self) -> bool {
        false
    }

    /// The lowest address a frame of the store's code may reach on the stack that code is on.
    pub(super) fn stack_limit_of_this_stack(&self) -> u64 {
        interpreter::stack_limit(STACK_RESERVE)
    }

    pub(super) fn host_function_on_thread_stack<R>(&mut self, function: impl FnOnce(&mut Store) -> R) -> R {
        function(self)
    }

    pub(super) fn embedder_on_thread_stack<R>(&mut self, function: impl FnOnce(&mut Store) -> R) -> R {
        function(self)
    }

    pub(super) fn libgc_on_thread_stack<R>(&self, function: impl FnOnce() -> R) -> R {
        function()
    }

    /// Visits nothing, since no call has a stack of its own.
    pub(super) fn trace_running_calls(&self, _: &Visitor) {}

    pub(super) fn suspend(&mut self) -> Result<Vec<Value>, Trap> {
        Err(Trap::Host(CANNOT_SUSPEND.to_string()))
    }
}
