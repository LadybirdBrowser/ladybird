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
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::message_port::{MessagePort, StructuredSerializeOptions};
use crate::html::structured_serialize::TransferListEntry;
use crate::html::window_or_worker_global_scope::global_scope_cell;
pub(crate) use crate::html::window_or_worker_global_scope::{cancel_animation_frame, request_animation_frame};
use crate::html::worker_global_scope::{Owner, WorkerGlobalScope, WorkerGlobalScopeRef, worker_global_scope};

unsafe extern "C" {
    fn web_html_worker_global_scope_close(global_scope: *mut c_void, is_dedicated: bool);
}

/// Enables the port message queue of the inside port of `global_scope`, a DedicatedWorkerGlobalScope, as its onmessage
/// setter does.
pub(crate) fn enable_internal_port(vm: &Vm, global_scope: *mut c_void) {
    // SAFETY: The global scope is live.
    MessagePort::enable(unsafe { WorkerGlobalScope::of(global_scope) }.internal_port(), vm);
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-dedicatedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The name getter steps are to return this's name.
    Ok(worker_global_scope(this).name())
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
    MessagePort::post_message_steps(worker_global_scope(this).internal_port(), cx, message, transfer)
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

/// https://html.spec.whatwg.org/multipage/imagebitmap-and-animations.html#concept-AnimationFrameProvider-supported
#[unsafe(no_mangle)]
pub extern "C" fn web_html_dedicated_worker_global_scope_is_supported(global_scope: WorkerGlobalScopeRef) -> bool {
    // An AnimationFrameProvider provider is considered supported if any of the following are true:
    global_scope.owner_set().iter().any(|owner| match owner {
        // - provider is a Window.
        // NOTE: provider is this DedicatedWorkerGlobalScope.

        // - provider's owner set contains a Document object.
        Owner::Document(_) => true,

        // - Any of the DedicatedWorkerGlobalScope objects in provider's owner set are supported.
        Owner::WorkerGlobalScope(worker) => worker.is_supported_animation_frame_provider,
    })
}
