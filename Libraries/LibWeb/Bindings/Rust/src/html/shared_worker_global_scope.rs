/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SharedWorkerGlobalScope, https://html.spec.whatwg.org/multipage/workers.html#sharedworkerglobalscope

use ak::Utf16String;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::world::BrandedCallContext;
use crate::html::worker_global_scope::worker_global_scope;

/// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworkerglobalscope-name
pub(crate) fn name(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // The name getter steps are to return this's name.
    Ok(worker_global_scope(this).name())
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworkerglobalscope-close
pub(crate) fn close(this: &DomEventTarget, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    let this = worker_global_scope(this);

    // The close() method steps are to close a worker given this.
    this.close_a_worker();

    // NB: This script can run on for as long as it wants to. The Hub has to know by the time it returns, as a
    //     constructor that runs after that may not pick a global whose closing flag is true.
    this.page().client().page_did_close_shared_worker();
    Ok(())
}
