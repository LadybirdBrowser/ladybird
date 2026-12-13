/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

unsafe extern "C" {
    fn web_html_remote_environment_settings_ref(settings: *mut c_void);
    fn web_html_remote_environment_settings_unref(settings: *mut c_void);
}

/// The settings of a settings object that another process hosts.
pub(crate) struct CppRemoteEnvironmentSettings(NonNull<c_void>);

impl CppRemoteEnvironmentSettings {
    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }
}

impl Clone for CppRemoteEnvironmentSettings {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to the settings, so they are live.
        unsafe { web_html_remote_environment_settings_ref(self.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for CppRemoteEnvironmentSettings {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the settings, which it lets go of.
        unsafe { web_html_remote_environment_settings_unref(self.as_ptr()) };
    }
}

/// A fetch client: a settings object of this process, or the settings of one another process hosts.
#[derive(Clone, Trace)]
pub(crate) enum FetchClient {
    SettingsObject(CppEnvironmentSettingsObject),
    Remote(#[gc(untraced)] CppRemoteEnvironmentSettings),
}

/// A fetch client that C++ lends, one of whose members is null.
///
/// NB: Laid out as RawFetchClient in HTML/Scripting/Fetching.cpp.
#[repr(C)]
pub struct RawFetchClient {
    settings_object: *mut c_void,
    remote_settings: *mut c_void,
}

impl FetchClient {
    /// # Safety
    ///
    /// The member of `fetch_client` that is not null must be live.
    pub(crate) unsafe fn from_raw(fetch_client: &RawFetchClient) -> Self {
        if let Some(remote_settings) = NonNull::new(fetch_client.remote_settings) {
            // SAFETY: Guaranteed by the caller. The clone takes a reference, and the lent one is not dropped.
            let lent = core::mem::ManuallyDrop::new(CppRemoteEnvironmentSettings(remote_settings));
            return Self::Remote((*lent).clone());
        }
        // SAFETY: Guaranteed by the caller.
        Self::SettingsObject(unsafe { CppEnvironmentSettingsObject::from_raw(fetch_client.settings_object) })
    }
}
