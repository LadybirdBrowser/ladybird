/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::html::navigable::CppNavigable;

unsafe extern "C" {
    fn web_html_navigation_params_navigable(navigation_params: *mut c_void) -> *mut c_void;
    fn web_html_navigation_params_response(navigation_params: *mut c_void) -> *mut c_void;
    /// Returns the realm execution context of a new Window for the browsing context that the navigation obtained.
    fn web_html_navigation_params_create_window_realm(navigation_params: *mut c_void) -> NonNull<c_void>;
    fn web_html_navigation_params_set_up_a_window_environment_settings_object(
        navigation_params: *mut c_void,
        realm_execution_context: NonNull<c_void>,
    );
    fn web_html_navigation_params_set_active_service_worker(
        navigation_params: *mut c_void,
        settings_object: *mut c_void,
    );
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

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// The realm execution context of a new Window for the browsing context that the navigation obtained, whose agent
    /// cluster is as the initialization of the document says.
    pub(crate) fn create_window_realm(&self) -> NonNull<c_void> {
        // SAFETY: The navigation params are live, and LibWeb returns a live RealmExecutionContext cell.
        unsafe { web_html_navigation_params_create_window_realm(self.0.as_ptr()) }
    }

    /// Sets up the settings object of a realm of create_window_realm(), as the initialization of the document says.
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-window-environment-settings-object
    ///
    /// # Safety
    ///
    /// `realm_execution_context` must be a live cell that create_window_realm() returned.
    pub(crate) unsafe fn set_up_a_window_environment_settings_object(&self, realm_execution_context: NonNull<c_void>) {
        // SAFETY: The navigation params are live, and the rest is guaranteed by the caller.
        unsafe {
            web_html_navigation_params_set_up_a_window_environment_settings_object(
                self.0.as_ptr(),
                realm_execution_context,
            );
        }
    }

    /// Sets the active service worker of `settings` to that of the initialization of the document.
    pub(crate) fn set_active_service_worker(&self, settings: &CppEnvironmentSettingsObject) {
        // SAFETY: The navigation params and the settings object are live.
        unsafe { web_html_navigation_params_set_active_service_worker(self.0.as_ptr(), settings.as_ptr()) };
    }
}
