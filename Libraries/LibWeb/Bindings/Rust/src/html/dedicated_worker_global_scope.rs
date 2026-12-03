/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of DedicatedWorkerGlobalScope that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/workers.html#dedicatedworkerglobalscope

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Object, RawNativeFunctionResult, Value};

use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::message_port::StructuredSerializeOptions;
use crate::html::window_or_worker_global_scope::{GlobalScopeString, global_scope_cell, global_scope_string};
pub(crate) use crate::html::window_or_worker_global_scope::{cancel_animation_frame, request_animation_frame};

unsafe extern "C" {
    fn web_html_dedicated_worker_global_scope_post_message(
        global_scope: *mut c_void,
        realm: *mut c_void,
        message: u64,
        transfer: *const *mut c_void,
        count: usize,
    ) -> RawNativeFunctionResult;
    fn web_html_worker_global_scope_close(global_scope: *mut c_void, is_dedicated: bool);
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    Ok(global_scope_string(this, GlobalScopeString::WorkerName))
}

fn post_message_steps(
    this: &DomEventTarget,
    cx: &CallContext,
    message: Value,
    transfer: &[Gc<Object>],
) -> WebIdlResult<()> {
    let transfer: Vec<*mut c_void> = transfer.iter().map(|object| object.as_ptr().cast()).collect();
    // SAFETY: The global scope, the realm, the message and the transferred objects are live.
    let result = unsafe {
        web_html_dedicated_worker_global_scope_post_message(
            global_scope_cell(this),
            cx.realm().as_ptr().cast(),
            message.to_raw(),
            transfer.as_ptr(),
            transfer.len(),
        )
    };
    result.into_completion()?;
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-postmessage
pub(crate) fn post_message_with_transfer(
    this: &DomEventTarget,
    cx: &mut CallContext,
    message: Value,
    transfer: MarkedVec<'_, Gc<Object>>,
) -> WebIdlResult<()> {
    post_message_steps(this, cx, message, &transfer.values())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-postmessage-options
pub(crate) fn post_message(
    this: &DomEventTarget,
    cx: &mut CallContext,
    message: Value,
    options: StructuredSerializeOptions<'_>,
) -> WebIdlResult<()> {
    post_message_steps(this, cx, message, &options.transfer.values())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-close
pub(crate) fn close(this: &DomEventTarget, _: &mut CallContext) -> WebIdlResult<()> {
    // SAFETY: The global scope is live.
    unsafe { web_html_worker_global_scope_close(global_scope_cell(this), true) };
    Ok(())
}
