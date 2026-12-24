/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Handles to the C++ environment settings objects.

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, Trace, Vm};
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl, Url};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::realm_data::realm_data;
use crate::html::environments::realm_execution_context;

unsafe extern "C" {
    fn web_bindings_principal_realm_settings_object(host_defined: *mut c_void) -> *mut c_void;
    fn web_bindings_environment_settings_object_time_origin(settings_object: *mut c_void) -> f64;
    fn web_bindings_environment_settings_object_is_secure_context(settings_object: *mut c_void) -> bool;
    fn web_bindings_environment_settings_object_cross_origin_isolated_capability(settings_object: *mut c_void) -> bool;
    fn web_bindings_environment_settings_object_agent_cluster(
        settings_object: *mut c_void,
        agent_cluster: *mut u64,
    ) -> bool;
    fn web_bindings_environment_settings_object_agent_cluster_is_origin_keyed(settings_object: *mut c_void) -> bool;
    fn web_bindings_environment_settings_object_top_level_origin(
        settings_object: *mut c_void,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    ) -> bool;
    fn web_bindings_environment_settings_object_api_base_url(
        settings_object: *mut c_void,
        url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
    fn web_bindings_environment_settings_object_current_wall_time(settings_object: *mut c_void) -> f64;
    fn web_bindings_environment_settings_object_id(
        settings_object: *mut c_void,
        id: *mut c_void,
        on_id: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    fn web_bindings_environment_settings_object_origin(
        settings_object: *mut c_void,
        origin: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    );
    fn web_bindings_environment_settings_object_creation_url(
        settings_object: *mut c_void,
        url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
    fn web_bindings_environment_settings_object_parse_url(
        settings_object: *mut c_void,
        url: usize,
        parsed_url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
    fn web_bindings_environment_settings_object_encoding_parse_url(
        settings_object: *mut c_void,
        url: usize,
        parsed_url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
}

pub(crate) unsafe extern "C" fn on_url(parsed_url: *mut c_void, url: *const RustUrl) {
    // SAFETY: parsed_url is the URL of the caller, and LibWeb lends the URL for the call.
    unsafe { *parsed_url.cast::<Option<Url>>() = Some((*url).to_url()) };
}

pub(crate) unsafe extern "C" fn on_origin(origin: *mut c_void, ffi_origin: *const FfiOrigin) {
    // SAFETY: origin is the origin of the caller, and LibWeb lends the origin for the call.
    unsafe { *origin.cast::<Option<Origin>>() = Some((*ffi_origin).to_origin()) };
}

unsafe extern "C" fn on_id(id: *mut c_void, bytes: ak::Span<'_, u8>) {
    // SAFETY: id is the string of the caller, and LibWeb lends the id, which is ASCII, for the call.
    unsafe { *id.cast::<String>() = String::from_utf8_lossy(bytes.as_slice()).into_owned() };
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-object
#[derive(Clone, Trace)]
pub(crate) struct CppEnvironmentSettingsObject(CppCell);

/// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-settings-object
pub(crate) fn relevant_settings_object(global_object: Gc<Object>) -> CppEnvironmentSettingsObject {
    // The relevant settings object for a platform object o is the environment settings object of the relevant realm
    // for o.
    // NB: The relevant realm of an object is its [[Realm]], and the environment settings object of a realm is the one
    //     of its principal realm.
    settings_object_of_realm(Vm::of_this_thread(), global_object.shape().realm())
}

/// The settings object of the realm, https://html.spec.whatwg.org/multipage/webappapis.html#concept-realm-settings-object,
/// which LibWeb is asked for once per realm.
pub(crate) fn settings_object_of_realm(vm: &Vm, realm: Gc<Realm>) -> CppEnvironmentSettingsObject {
    let data = realm_data(vm, realm);
    if let Some(settings_object) = data.settings_object() {
        return settings_object;
    }
    let host_defined = realm.host_defined().expect("a realm of LibWeb has host defined data");
    // SAFETY: The host defined data of a realm of LibWeb is a live Web::Bindings::HostDefined, and LibWeb returns the
    //         live settings object of the realm.
    let settings_object = CppEnvironmentSettingsObject(unsafe {
        CppCell::from_raw(web_bindings_principal_realm_settings_object(host_defined.as_ptr()))
    });
    data.set_settings_object(&settings_object);
    settings_object
}

/// The VM and the realm of a settings object that LibWeb's C++ passes an entry point.
pub(crate) fn settings_object_argument(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> (&Vm, Gc<Realm>) {
    (
        settings_object.vm(),
        CppEnvironmentSettingsObject::from_lent(settings_object).realm(),
    )
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#current-settings-object
pub(crate) fn current_settings_object(vm: &Vm) -> CppEnvironmentSettingsObject {
    // Then, the current settings object is the environment settings object of the current realm.
    settings_object_of_realm(vm, vm.current_realm().expect("there is a current realm"))
}

impl CppEnvironmentSettingsObject {
    /// # Safety
    ///
    /// `environment` must be a live environment settings object.
    pub(crate) unsafe fn from_raw(environment: *mut c_void) -> Self {
        // SAFETY: The caller passes a live environment settings object.
        Self(unsafe { CppCell::from_raw(environment) })
    }

    /// Keeps alive the settings object that C++ lends.
    pub(crate) fn from_lent(settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>) -> Self {
        Self(CppCell::from_lent(settings_object))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    pub(crate) fn id(&self) -> String {
        let mut id = String::new();
        // SAFETY: The settings object is live, and the id outlives the call.
        unsafe { web_bindings_environment_settings_object_id(self.as_ptr(), (&raw mut id).cast(), on_id) };
        id
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-global
    pub(crate) fn global_object(&self) -> Gc<Object> {
        // An environment settings object's Realm then has a [[GlobalObject]] field, which contains the environment
        // settings object's global object.
        self.realm().global_object()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#environment-settings-object's-realm
    pub(crate) fn realm(&self) -> Gc<Realm> {
        // An environment settings object's realm execution context's Realm component is the environment settings
        // object's Realm.
        // SAFETY: The settings object owns its realm execution context, which lives as long as it does.
        unsafe { realm_execution_context(self).as_ref() }
            .realm()
            .expect("a settings object has a realm")
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#secure-context
    pub(crate) fn is_secure_context(&self) -> bool {
        // SAFETY: The settings object is live.
        unsafe { web_bindings_environment_settings_object_is_secure_context(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-cross-origin-isolated-capability
    pub(crate) fn cross_origin_isolated_capability(&self) -> bool {
        // SAFETY: The settings object is live.
        unsafe { web_bindings_environment_settings_object_cross_origin_isolated_capability(self.as_ptr()) }
    }

    /// The ID of the agent cluster of the settings object's agent, if it has one.
    pub(crate) fn agent_cluster(&self) -> Option<u64> {
        let mut agent_cluster = 0;
        // SAFETY: The settings object is live, and the agent cluster is written if there is one.
        unsafe { web_bindings_environment_settings_object_agent_cluster(self.as_ptr(), &raw mut agent_cluster) }
            .then_some(agent_cluster)
    }

    /// https://html.spec.whatwg.org/multipage/document-sequences.html#is-origin-keyed
    // NB: The settings object must be that of a Window.
    pub(crate) fn agent_cluster_is_origin_keyed(&self) -> bool {
        // SAFETY: The settings object is live.
        unsafe { web_bindings_environment_settings_object_agent_cluster_is_origin_keyed(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-time-origin
    pub(crate) fn time_origin(&self) -> f64 {
        // SAFETY: The settings object is live.
        unsafe { web_bindings_environment_settings_object_time_origin(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-origin
    pub(crate) fn origin(&self) -> Origin {
        let mut origin = None;
        // SAFETY: The settings object is live, and the origin outlives the call.
        unsafe { web_bindings_environment_settings_object_origin(self.as_ptr(), (&raw mut origin).cast(), on_origin) };
        origin.expect("LibWeb lends the origin")
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    pub(crate) fn creation_url(&self) -> Url {
        let mut url = None;
        // SAFETY: The settings object is live, and the URL outlives the call.
        unsafe { web_bindings_environment_settings_object_creation_url(self.as_ptr(), (&raw mut url).cast(), on_url) };
        url.expect("LibWeb lends the creation URL")
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
    pub(crate) fn top_level_origin(&self) -> Option<Origin> {
        let mut origin = None;
        // SAFETY: The settings object is live, and the origin outlives the call.
        unsafe {
            web_bindings_environment_settings_object_top_level_origin(
                self.as_ptr(),
                (&raw mut origin).cast(),
                on_origin,
            )
        };
        origin
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#api-base-url
    pub(crate) fn api_base_url(&self) -> Url {
        let mut url = None;
        // SAFETY: The settings object is live, and the URL outlives the call.
        unsafe { web_bindings_environment_settings_object_api_base_url(self.as_ptr(), (&raw mut url).cast(), on_url) };
        url.expect("LibWeb lends the API base URL")
    }

    /// https://w3c.github.io/hr-time/#dfn-current-wall-time
    pub(crate) fn current_wall_time(&self) -> f64 {
        // SAFETY: The settings object is live.
        unsafe { web_bindings_environment_settings_object_current_wall_time(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#parse-a-url
    pub(crate) fn parse_url(&self, url: &Utf16String) -> Option<Url> {
        let mut parsed_url = None;
        // SAFETY: The settings object is live, the URL is lent for the call, and the parsed URL outlives it.
        unsafe {
            web_bindings_environment_settings_object_parse_url(
                self.as_ptr(),
                url.raw_identity(),
                (&raw mut parsed_url).cast(),
                on_url,
            );
        }
        parsed_url
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
    pub(crate) fn encoding_parse_url(&self, url: &Utf16String) -> Option<Url> {
        let mut parsed_url = None;
        // SAFETY: The settings object is live, the URL is lent for the call, and the parsed URL outlives it.
        unsafe {
            web_bindings_environment_settings_object_encoding_parse_url(
                self.as_ptr(),
                url.raw_identity(),
                (&raw mut parsed_url).cast(),
                on_url,
            );
        }
        parsed_url
    }
}
