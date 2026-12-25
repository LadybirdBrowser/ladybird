/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#workerglobalscope

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::dom::prefix::EventTargetPrefix;
use crate::dom::trace::ForeignCellMember;

#[repr(C)]
pub struct WorkerGlobalScopeCore {
    /// The WorkerGlobalScope of Bindings/Rust/src/html/worker_global_scope.rs.
    state: ForeignCellMember,
}

/// The start of every HTML::WorkerGlobalScope.
#[repr(C)]
pub struct WorkerGlobalScopePrefix {
    event_target: EventTargetPrefix,
    core: WorkerGlobalScopeCore,
}

impl WorkerGlobalScopeCore {
    /// The core of the WorkerGlobalScope whose cell starts at `global_scope`.
    ///
    /// # Safety
    ///
    /// `global_scope` must be the start of a live HTML::WorkerGlobalScope, which the caller keeps alive for `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(global_scope: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every WorkerGlobalScope starts with a WorkerGlobalScopePrefix, which
        //         WorkerGlobalScope.cpp asserts.
        unsafe { &global_scope.cast::<WorkerGlobalScopePrefix>().as_ref().core }
    }

    #[inline(always)]
    pub fn state(&self) -> NonNull<c_void> {
        self.state
            .get()
            .expect("a WorkerGlobalScope has its state from its construction on")
    }
}
