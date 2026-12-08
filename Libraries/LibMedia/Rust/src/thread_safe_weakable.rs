/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type WeakLink<T> = Arc<Mutex<Option<Arc<T>>>>;

fn lock_weak_link<T>(link: &WeakLink<T>) -> MutexGuard<'_, Option<Arc<T>>> {
    link.lock().unwrap_or_else(PoisonError::into_inner)
}

// Reaches a target from any thread without keeping it alive, and without ever dropping it on that thread.
pub struct ThreadSafeWeakRef<T> {
    link: Option<WeakLink<T>>,
}

impl<T> Clone for ThreadSafeWeakRef<T> {
    fn clone(&self) -> Self {
        Self {
            link: self.link.clone(),
        }
    }
}

impl<T> Default for ThreadSafeWeakRef<T> {
    fn default() -> Self {
        Self { link: None }
    }
}

impl<T> ThreadSafeWeakRef<T> {
    // Runs the callback under the link's mutex: revocation blocks until in-flight callbacks return,
    // so the callback must not block or acquire locks held around revocation.
    pub fn with_target<R>(&self, callback: impl FnOnce(&T) -> R) -> Option<R> {
        let target = lock_weak_link(self.link.as_ref()?);
        target.as_deref().map(callback)
    }
}

// Hands out weak references to a target until they are revoked, which dropping it does. The target is kept alive
// until then, and is let go of by the thread that revokes.
pub struct ThreadSafeWeakable<T> {
    link: WeakLink<T>,
}

impl<T> ThreadSafeWeakable<T> {
    pub fn new(target: Arc<T>) -> Self {
        Self {
            link: Arc::new(Mutex::new(Some(target))),
        }
    }

    pub fn make_weak_ref(&self) -> ThreadSafeWeakRef<T> {
        ThreadSafeWeakRef {
            link: Some(self.link.clone()),
        }
    }

    pub fn revoke_weak_refs(&self) {
        let target = lock_weak_link(&self.link).take();
        drop(target);
    }
}

impl<T> Drop for ThreadSafeWeakable<T> {
    fn drop(&mut self) {
        self.revoke_weak_refs();
    }
}

#[cfg(test)]
mod tests;
