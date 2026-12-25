/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! DedicatedWorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#dedicatedworkerglobalscope

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::trace::ForeignCellMember;
use crate::html::worker_global_scope::WorkerGlobalScopePrefix;

#[repr(C)]
pub struct DedicatedWorkerGlobalScopeCore {
    /// The DedicatedWorkerGlobalScope of Bindings/Rust/src/html/dedicated_worker_global_scope.rs.
    state: ForeignCellMember,
}

/// The start of every HTML::DedicatedWorkerGlobalScope.
#[repr(C)]
pub struct DedicatedWorkerGlobalScopePrefix {
    worker_global_scope: WorkerGlobalScopePrefix,
    core: DedicatedWorkerGlobalScopeCore,
}

impl DedicatedWorkerGlobalScopeCore {
    /// The core of the DedicatedWorkerGlobalScope whose cell starts at `global_scope`.
    ///
    /// # Safety
    ///
    /// `global_scope` must be the start of a live HTML::DedicatedWorkerGlobalScope, which the caller keeps alive for
    /// `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(global_scope: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every DedicatedWorkerGlobalScope starts with a
        //         DedicatedWorkerGlobalScopePrefix, which DedicatedWorkerGlobalScope.cpp asserts.
        unsafe { &global_scope.cast::<DedicatedWorkerGlobalScopePrefix>().as_ref().core }
    }

    #[inline(always)]
    pub fn state(&self) -> NonNull<c_void> {
        self.state
            .get()
            .expect("a DedicatedWorkerGlobalScope has its state from its construction on")
    }
}
