/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SharedWorkerGlobalScope that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/workers.html#sharedworkerglobalscope

use core::ffi::c_void;

use ak::Utf16String;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::world::BrandedCallContext;
use crate::html::window_or_worker_global_scope::{GlobalScopeString, global_scope_cell, global_scope_string};

unsafe extern "C" {
    fn web_html_worker_global_scope_close(global_scope: *mut c_void, is_dedicated: bool);
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(global_scope_string(this, cx, GlobalScopeString::WorkerName))
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworkerglobalscope-close
pub(crate) fn close(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The global scope is live.
    unsafe { web_html_worker_global_scope_close(global_scope_cell(this), false) };
    Ok(())
}
