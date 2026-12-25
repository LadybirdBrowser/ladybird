/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ServiceWorkerGlobalScope, https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::trace::ForeignCellMember;
use crate::html::worker_global_scope::WorkerGlobalScopePrefix;

#[repr(C)]
pub struct ServiceWorkerGlobalScopeCore {
    /// The ServiceWorkerGlobalScope of Bindings/Rust/src/service_worker/service_worker_global_scope.rs.
    state: ForeignCellMember,
}

/// The start of every ServiceWorker::ServiceWorkerGlobalScope.
#[repr(C)]
pub struct ServiceWorkerGlobalScopePrefix {
    worker_global_scope: WorkerGlobalScopePrefix,
    core: ServiceWorkerGlobalScopeCore,
}

impl ServiceWorkerGlobalScopeCore {
    /// The core of the ServiceWorkerGlobalScope whose cell starts at `global_scope`.
    ///
    /// # Safety
    ///
    /// `global_scope` must be the start of a live ServiceWorker::ServiceWorkerGlobalScope, which the caller keeps alive for
    /// `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(global_scope: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every ServiceWorkerGlobalScope starts with a
        //         ServiceWorkerGlobalScopePrefix, which ServiceWorkerGlobalScope.cpp asserts.
        unsafe { &global_scope.cast::<ServiceWorkerGlobalScopePrefix>().as_ref().core }
    }

    #[inline(always)]
    pub fn state(&self) -> NonNull<c_void> {
        self.state
            .get()
            .expect("a ServiceWorkerGlobalScope has its state from its construction on")
    }
}
