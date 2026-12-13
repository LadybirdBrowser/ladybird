/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Policy containers, https://html.spec.whatwg.org/multipage/browsers.html#policy-containers

use core::ffi::c_void;
use core::ptr::NonNull;

unsafe extern "C" {
    fn web_bindings_policy_container_clone(policy_container: *mut c_void) -> *mut c_void;
    fn web_bindings_policy_container_unref(policy_container: *mut c_void);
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
}

impl Drop for CppPolicyContainer {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the policy container, which it lets go of.
        unsafe { web_bindings_policy_container_unref(self.as_ptr()) };
    }
}
