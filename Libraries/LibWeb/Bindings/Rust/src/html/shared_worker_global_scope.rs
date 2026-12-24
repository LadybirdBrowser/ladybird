/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SharedWorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#sharedworkerglobalscope

use core::ffi::c_void;

use ak::Utf16String;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::world::BrandedCallContext;
use crate::html::window_or_worker_global_scope::global_scope_cell;
use crate::html::worker_global_scope::worker_global_scope;

unsafe extern "C" {
    fn web_html_worker_global_scope_close(global_scope: *mut c_void, is_dedicated: bool);
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The name getter steps are to return this's name.
    Ok(worker_global_scope(this).name())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworkerglobalscope-close
pub(crate) fn close(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The global scope is live.
    unsafe { web_html_worker_global_scope_close(global_scope_cell(this), false) };
    Ok(())
}
