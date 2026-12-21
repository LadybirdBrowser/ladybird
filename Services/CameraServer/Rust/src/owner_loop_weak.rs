/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak};
use std::rc::{Rc, Weak};

// A LoopBoundWeak that goes back to its loop to be dropped, since one dropped last on another thread leaks what it holds.
pub(crate) struct OwnerLoopWeak<T: 'static> {
    event_loop: EventLoopHandle,
    weak: Option<LoopBoundWeak<T>>,
}

impl<T: 'static> OwnerLoopWeak<T> {
    pub(crate) fn new(event_loop: EventLoopHandle, target: Weak<T>) -> Self {
        Self {
            weak: Some(LoopBoundWeak::new(event_loop.clone(), target)),
            event_loop,
        }
    }

    pub(crate) fn post(&self, task: impl FnOnce(Rc<T>) + Send + 'static) {
        if let Some(weak) = &self.weak {
            weak.post(task);
        }
    }
}

impl<T: 'static> Clone for OwnerLoopWeak<T> {
    fn clone(&self) -> Self {
        Self {
            event_loop: self.event_loop.clone(),
            weak: self.weak.clone(),
        }
    }
}

impl<T: 'static> Drop for OwnerLoopWeak<T> {
    fn drop(&mut self) {
        let Some(weak) = self.weak.take() else {
            return;
        };
        if !self.event_loop.is_current() {
            self.event_loop.deferred_invoke(move || drop(weak));
        }
    }
}
