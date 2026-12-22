/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lifecycle and diagnostics for the process heap. Safe callers cannot
//! choose an arbitrary domain for an allocation on this heap.
//!
//! ```compile_fail
//! use liballocator::{Domain, process};
//! process::with(|heap| heap.allocate(Domain::Object, 64, 8));
//! ```

use crate::heap::Cache;
use crate::{Allocator, Domain, Local};
use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ptr::null_mut;

static HEAP: Allocator = Allocator::new();

struct Owner(Local<'static>);

std::thread_local! {
    // The cache that LOCAL holds, or null before its first use and after its
    // destruction. It needs neither lazy initialization nor a destructor, so
    // every allocation can read it without checking the state of either.
    static CACHE: Cell<*mut Cache> = const { Cell::new(null_mut()) };
    static LOCAL: Owner = Owner(HEAP.local());
}

impl Drop for Owner {
    fn drop(&mut self) {
        CACHE.set(null_mut());
    }
}

// Other thread-local destructors can free memory after the cache drops.
// Continue using the same heap without resurrecting the thread cache.
#[cold]
#[inline(never)]
fn create_cache() -> *mut Cache {
    let cache = LOCAL.try_with(|owner| owner.0.cache()).unwrap_or(null_mut());
    CACHE.set(cache);
    cache
}

#[inline(always)]
pub(crate) fn with<R>(f: impl FnOnce(&Local<'static>) -> R) -> R {
    let mut cache = CACHE.get();
    if cache.is_null() {
        cache = create_cache();
    }
    // SAFETY: The cache is null or belongs to this thread's LOCAL, which
    // outlives the call. The borrowed handle must not destroy it.
    f(&ManuallyDrop::new(unsafe { HEAP.local_with(cache) }))
}

/// Raw entry point for the browser's allocator shim.
///
/// # Safety
/// The caller must enforce domain selection and preserve the ownership
/// and layout of each allocation crossing the foreign interface.
#[cfg(feature = "ffi")]
#[inline(always)]
pub unsafe fn with_ffi_heap<R>(f: impl FnOnce(&Local<'static>) -> R) -> R {
    with(f)
}

/// Return the domain of the reservation containing this address.
/// Interior pointers are accepted. This does not establish liveness.
pub fn reserved_domain(address: *const u8) -> Option<Domain> {
    HEAP.reserved_domain(address)
}

/// Flush this thread's cache and request an idle sweep of the process heap.
pub fn collect() {
    with(|heap| heap.collect());
}

/// Flush this thread's cache and force a sweep of the process heap.
pub fn force_collect() {
    with(|heap| heap.force_collect());
}

/// Forget the inherited refill order after a quiescent, single-threaded fork.
pub fn did_fork() {
    with(|heap| heap.did_fork());
}

#[cfg(test)]
mod tests {
    use super::LOCAL;
    use core::alloc::{GlobalAlloc, Layout};
    use core::sync::atomic::{AtomicBool, Ordering};
    use std::cell::Cell;

    #[test]
    fn another_thread_local_can_free_after_cache_teardown() {
        static FREED_AFTER_TEARDOWN: AtomicBool = AtomicBool::new(false);
        const LAYOUT: Layout = Layout::new::<[u8; 128]>();
        struct Owner(Cell<*mut u8>);

        impl Drop for Owner {
            fn drop(&mut self) {
                let p = self.0.get();
                if !p.is_null() {
                    // SAFETY: The thread transfers its only allocation to this owner.
                    unsafe { crate::Global.dealloc(p, LAYOUT) };
                    FREED_AFTER_TEARDOWN.store(LOCAL.try_with(|_| ()).is_err(), Ordering::Release);
                }
            }
        }

        std::thread_local! {
            static OWNER: Owner = const { Owner(Cell::new(core::ptr::null_mut())) };
        }
        std::thread::spawn(|| {
            // Initialize the owner first so its destructor runs last.
            OWNER.with(|owner| {
                // SAFETY: LAYOUT is nonempty and the owner is still empty.
                let p = unsafe { crate::Global.alloc(LAYOUT) };
                assert!(!p.is_null());
                owner.0.set(p);
            });
        })
        .join()
        .unwrap();
        assert!(FREED_AFTER_TEARDOWN.load(Ordering::Acquire));
    }
}
