/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of DedicatedWorkerGlobalScope that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/workers.html#dedicatedworkerglobalscope

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::message_port::{MessagePort, StructuredSerializeOptions};
use crate::html::structured_serialize::TransferListEntry;
use crate::html::window_or_worker_global_scope::{GlobalScopeString, global_scope_cell, global_scope_string};
pub(crate) use crate::html::window_or_worker_global_scope::{cancel_animation_frame, request_animation_frame};

unsafe extern "C" {
    fn web_html_dedicated_worker_global_scope_internal_port(global_scope: *mut c_void) -> *mut c_void;
    fn web_html_worker_global_scope_close(global_scope: *mut c_void, is_dedicated: bool);
}

/// Enables the port message queue of the inside port of `global_scope`, a DedicatedWorkerGlobalScope, as its onmessage
/// setter does.
pub(crate) fn enable_internal_port(vm: &Vm, global_scope: *mut c_void) {
    // SAFETY: The global scope is live, and LibWeb returns its live inside port.
    let port: Ref<MessagePort> =
        unsafe { cell_from_abi(web_html_dedicated_worker_global_scope_internal_port(global_scope)) };
    MessagePort::enable(port, vm);
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(global_scope_string(this, cx, GlobalScopeString::WorkerName))
}

/// The postMessage(message, transfer) and postMessage(message, options) methods on DedicatedWorkerGlobalScope objects
/// act as if, when invoked, it immediately invoked the respective postMessage(message, transfer) and
/// postMessage(message, options) on the port, with the same arguments, and returned the same return value.
fn post_message_steps(
    this: &DomEventTarget,
    cx: &BrandedCallContext<'_>,
    message: Value,
    transfer: &[impl TransferListEntry],
) -> WebIdlResult<()> {
    // SAFETY: The global scope is live, and LibWeb returns its live inside port.
    let port: Ref<MessagePort> = unsafe {
        cell_from_abi(web_html_dedicated_worker_global_scope_internal_port(global_scope_cell(
            this,
        )))
    };
    MessagePort::post_message_steps(port, cx, message, transfer)
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-postmessage
pub(crate) fn post_message_with_transfer<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    message: world::Value<'w>,
    transfer: MarkedVec<'_, StoredValue>,
) -> WebIdlResult<()> {
    post_message_steps(this, cx, message.raw(), &transfer.values())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-postmessage-options
pub(crate) fn post_message<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
    message: world::Value<'w>,
    options: StructuredSerializeOptions<'_>,
) -> WebIdlResult<()> {
    post_message_steps(this, cx, message.raw(), &options.transfer.values())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-close
pub(crate) fn close(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // SAFETY: The global scope is live.
    unsafe { web_html_worker_global_scope_close(global_scope_cell(this), true) };
    Ok(())
}
