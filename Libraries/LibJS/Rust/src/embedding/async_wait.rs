/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use std::sync::{Arc, PoisonError};

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::runtime::async_wait::AsyncWaitAgent;
use crate::runtime::realm::Realm;

/// Scheduling for asynchronous atomic waits. wake() can run on any thread and receives an owned queue reference.
/// It must arrange dispatch on the owning thread, then drop that reference, including if dispatch is canceled.
/// The other scheduling callbacks run on the VM's thread. destroy() can run on any thread after the last wake returns.
#[derive(Clone, Copy)]
pub struct AsyncWaitHostHooks {
    pub data: *mut c_void,
    pub wake: unsafe fn(*mut c_void, AsyncWaitQueue),
    pub destroy: unsafe fn(*mut c_void),
    pub enqueue_resolution: fn(&Vm, u64, Gc<Realm>),
    pub schedule_timeout: fn(&Vm, u64, Gc<Realm>, f64) -> i32,
    pub cancel_timeout: fn(&Vm, Gc<Realm>, i32),
}

/// An owned reference to the queue of the asynchronous atomic waits of an agent, which wake() receives.
pub struct AsyncWaitQueue(Arc<AsyncWaitAgent>);

impl AsyncWaitQueue {
    /// Completes the waits of the queue whose results are ready. This must run on the thread of the queue's agent.
    pub fn dispatch(&self) {
        self.0.dispatch();
    }

    /// The reference as a pointer, which from_raw() turns back into it.
    pub fn into_raw(self) -> *const c_void {
        Arc::into_raw(self.0).cast()
    }

    /// # Safety
    ///
    /// `queue` must come from into_raw(), and must not be used again.
    pub unsafe fn from_raw(queue: *const c_void) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { Arc::from_raw(queue.cast::<AsyncWaitAgent>()) })
    }
}

pub(crate) struct AsyncWaitHooks(AsyncWaitHostHooks);

// SAFETY: The installer guarantees that wake/destroy and their context can be used from any thread. The runtime
// calls the other hooks only on the VM's thread.
unsafe impl Send for AsyncWaitHooks {}
// SAFETY: As above; concurrent wake calls are permitted by the installation contract.
unsafe impl Sync for AsyncWaitHooks {}

impl Drop for AsyncWaitHooks {
    fn drop(&mut self) {
        // SAFETY: The last owner releases the context after every callback has returned.
        unsafe { (self.0.destroy)(self.0.data) };
    }
}

impl AsyncWaitHooks {
    pub(crate) fn wake(&self, agent: Arc<AsyncWaitAgent>) {
        // SAFETY: The host owns this retained reference and must drop it after dispatch or cancellation.
        unsafe { (self.0.wake)(self.0.data, AsyncWaitQueue(agent)) };
    }

    pub(crate) fn enqueue_resolution(&self, vm: &Vm, id: u64, realm: Gc<Realm>) {
        (self.0.enqueue_resolution)(vm, id, realm);
    }

    pub(crate) fn schedule_timeout(&self, vm: &Vm, id: u64, realm: Gc<Realm>, milliseconds: f64) -> i32 {
        (self.0.schedule_timeout)(vm, id, realm, milliseconds)
    }

    pub(crate) fn cancel_timeout(&self, vm: &Vm, realm: Gc<Realm>, timer: i32) {
        (self.0.cancel_timeout)(vm, realm, timer);
    }
}

impl Vm {
    /// Has the VM schedule its asynchronous atomic waits with the hooks.
    ///
    /// # Safety
    ///
    /// The hooks must satisfy the threading contract of AsyncWaitHostHooks. Ownership of hooks.data transfers to the
    /// VM; the host must keep any realm it queues alive until its callback runs.
    pub unsafe fn set_async_wait_hooks(&self, hooks: AsyncWaitHostHooks) {
        *self
            .async_wait_agent()
            .hooks
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(AsyncWaitHooks(hooks)));
    }

    /// Forgets the host timer of the wait, as it fired. Call this before queuing the wait's timeout job.
    pub fn async_wait_timer_fired(&self, id: u64) {
        if let Some(wait) = self
            .async_waits()
            .borrow_mut(self)
            .iter_mut()
            .find(|wait| wait.id == id)
        {
            wait.host_timer = None;
        }
    }
}
