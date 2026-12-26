/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#barprop

use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libweb_rust::html::browsing_context::BrowsingContextRef;

use crate::bindings::WebIdlResult;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

#[derive(Trace)]
pub(crate) struct BarProp {
    window: CppWindow,
}

impl Wrappable for BarProp {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.window.realm())
    }
}

impl BarProp {
    pub(crate) fn create(vm: &Vm, window: CppWindow) -> Ref<Self> {
        allocate(vm, |_| BarProp { window })
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-barprop-visible
    pub(crate) fn visible(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // 1. Let browsingContext be this's relevant global object's browsing context.
        let browsing_context = self.window.browsing_context();

        // 2. If browsingContext is null, then return true.
        let Some(browsing_context) = browsing_context else {
            return Ok(true);
        };

        // 3. Return the negation of browsingContext's top-level browsing context's is popup.
        // NB: Another process holds the top-level browsing context where it hosts its active document.
        Ok(!browsing_context
            .as_browsing_context_ref()
            .top_level_browsing_context()
            .is_some_and(BrowsingContextRef::is_popup))
    }
}
