/*
 * Copyright (c) 2025-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#barprop

use core::ffi::c_void;

use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_html_bar_prop_window_browsing_context(window: *mut c_void) -> *mut c_void;
    fn web_html_bar_prop_top_level_browsing_context_is_popup(browsing_context: *mut c_void) -> bool;
}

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
        // SAFETY: The Window is live.
        let browsing_context = unsafe { web_html_bar_prop_window_browsing_context(self.window.as_ptr()) };

        // 2. If browsingContext is null, then return true.
        if browsing_context.is_null() {
            return Ok(true);
        }

        // 3. Return the negation of browsingContext's top-level browsing context's is popup.
        // SAFETY: The browsing context is live.
        Ok(!unsafe { web_html_bar_prop_top_level_browsing_context_is_popup(browsing_context) })
    }
}
