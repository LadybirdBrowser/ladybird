/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::html::navigable::CppNavigable;

unsafe extern "C" {
    fn web_html_navigation_params_navigable(navigation_params: *mut c_void) -> *mut c_void;
    fn web_html_navigation_params_response(navigation_params: *mut c_void) -> *mut c_void;
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigation-params
#[derive(Clone, Trace)]
pub(crate) struct CppNavigationParams(CppCell);

impl CppNavigationParams {
    pub(crate) fn from_lent(navigation_params: &LentCppCell<cpp_class::NavigationParams>) -> Self {
        Self(CppCell::from_lent(navigation_params))
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigation-params-navigable
    pub(crate) fn navigable(&self) -> Option<CppNavigable> {
        // SAFETY: The navigation params are live, and LibWeb returns null or a live navigable.
        let navigable = unsafe { web_html_navigation_params_navigable(self.0.as_ptr()) };
        // SAFETY: The navigable is live.
        (!navigable.is_null()).then(|| unsafe { CppNavigable::from_raw(navigable) })
    }

    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigation-params-response
    pub(crate) fn response(&self) -> CppResponseView {
        // SAFETY: The navigation params are live, and have a live response.
        unsafe { CppResponseView::from_raw(web_html_navigation_params_response(self.0.as_ptr())) }
    }
}
