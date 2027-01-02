/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Policy containers, https://html.spec.whatwg.org/multipage/browsers.html#policy-containers

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::html::embedder_policy::EmbedderPolicyValue;
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

unsafe extern "C" {
    fn web_bindings_policy_container_clone(policy_container: *mut c_void) -> *mut c_void;
    fn web_bindings_policy_container_unref(policy_container: *mut c_void);
    fn web_html_policy_container_embedder_policy_value(policy_container: *mut c_void) -> EmbedderPolicyValue;
    fn web_html_policy_container_referrer_policy(policy_container: *mut c_void) -> ReferrerPolicy;
    fn web_html_policy_container_inherit_insecure_requests_policy(policy_container: *mut c_void, context: *mut c_void);
    fn web_html_create_a_policy_container_from_a_fetch_response(
        response: *mut c_void,
        environment: *mut c_void,
    ) -> *mut c_void;
}

/// A reference to a policy container, https://html.spec.whatwg.org/multipage/browsers.html#policy-container
pub(crate) struct CppPolicyContainer(NonNull<c_void>);

impl CppPolicyContainer {
    /// # Safety
    ///
    /// `policy_container` must be a policy container that LibWeb hands over a reference to.
    pub(crate) unsafe fn adopt(policy_container: *mut c_void) -> Self {
        Self(NonNull::new(policy_container).expect("LibWeb hands over a policy container"))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://html.spec.whatwg.org/multipage/browsers.html#clone-a-policy-container
    pub(crate) fn clone_policy_container(&self) -> Self {
        // SAFETY: This holds a reference to the policy container, and LibWeb hands over a reference to its clone.
        unsafe { Self::adopt(web_bindings_policy_container_clone(self.as_ptr())) }
    }

    /// The value of https://html.spec.whatwg.org/multipage/browsers.html#policy-container-embedder-policy
    pub(crate) fn embedder_policy_value(&self) -> EmbedderPolicyValue {
        // SAFETY: This holds a reference to the policy container.
        unsafe { web_html_policy_container_embedder_policy_value(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/browsers.html#policy-container-referrer-policy
    pub(crate) fn referrer_policy(&self) -> ReferrerPolicy {
        // SAFETY: This holds a reference to the policy container.
        unsafe { web_html_policy_container_referrer_policy(self.as_ptr()) }
    }

    /// https://w3c.github.io/webappsec-upgrade-insecure-requests/#nesting
    pub(crate) fn inherit_insecure_requests_policy(&self, context: &Self) {
        // SAFETY: These hold references to the policy containers.
        unsafe { web_html_policy_container_inherit_insecure_requests_policy(self.as_ptr(), context.as_ptr()) };
    }
}

/// https://html.spec.whatwg.org/multipage/browsers.html#creating-a-policy-container-from-a-fetch-response
pub(crate) fn create_a_policy_container_from_a_fetch_response(
    response: &CppResponseView,
    environment: &CppEnvironmentSettingsObject,
) -> CppPolicyContainer {
    // SAFETY: The response and the environment are live, and LibWeb hands over a reference to the policy container.
    unsafe {
        CppPolicyContainer::adopt(web_html_create_a_policy_container_from_a_fetch_response(
            response.as_ptr(),
            environment.as_ptr(),
        ))
    }
}

impl Drop for CppPolicyContainer {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the policy container, which it lets go of.
        unsafe { web_bindings_policy_container_unref(self.as_ptr()) };
    }
}
