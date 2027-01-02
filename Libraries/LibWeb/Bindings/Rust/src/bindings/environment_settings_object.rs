/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Handles to the environment settings objects, whose state is in Libraries/LibWeb/Rust/src/html/environments.rs.

use core::ffi::c_void;

use ak::Utf16String;
use ak::time::UnixDateTime;
use libjs_rust::api::{Gc, Object, Realm, Trace, Vm};
use liburl_rust::origin::Origin;
use liburl_rust::{FfiOrigin, RustUrl, Url};
use libweb_rust::dom::event_target::EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE;
use libweb_rust::domurl;
use libweb_rust::html::environments::{
    EnvironmentSettingsObjectAlgorithms, EnvironmentSettingsObjectCore, InitialDocumentTiming,
};
use libwebcommon_rust::high_resolution_time::clocks::{coarsen_time, unsafe_shared_current_time};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::global_object::CppWindow;
use crate::html::environments::realm_execution_context;
use crate::html::worker_global_scope::{WorkerGlobalScope, WorkerGlobalScopeRef};
use crate::html::{window_environment_settings_object, worker_environment_settings_object};
use crate::page::page_client::CppPageClient;

unsafe extern "C" {
    fn web_high_resolution_time_current_high_resolution_time(settings_object: *mut c_void) -> f64;
    /// The steps of is_secure_context() that LibWebCommon runs. A null origin is null.
    fn web_html_is_secure_context_given_top_level(
        top_level_creation_url: &RustUrl,
        top_level_origin: Option<&FfiOrigin>,
    ) -> bool;
}

pub(crate) unsafe extern "C" fn on_url(parsed_url: *mut c_void, url: *const RustUrl) {
    // SAFETY: parsed_url is the URL of the caller, and LibWeb lends the URL for the call.
    unsafe { *parsed_url.cast::<Option<Url>>() = Some((*url).to_url()) };
}

pub(crate) unsafe extern "C" fn on_origin(origin: *mut c_void, ffi_origin: *const FfiOrigin) {
    // SAFETY: origin is the origin of the caller, and LibWeb lends the origin for the call.
    unsafe { *origin.cast::<Option<Origin>>() = Some((*ffi_origin).to_origin()) };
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

/// https://html.spec.whatwg.org/multipage/webappapis.html#concept-realm-settings-object
pub(crate) fn settings_object_of_realm(_vm: &Vm, realm: Gc<Realm>) -> CppEnvironmentSettingsObject {
    // A realm has a [[HostDefined]] field, which contains the realm's settings object.
    let host_defined = realm.host_defined().expect("a realm of LibWeb has a settings object");
    // SAFETY: The [[HostDefined]] of a realm of LibWeb is a live settings object, which the realm keeps alive.
    unsafe { CppEnvironmentSettingsObject::from_raw(host_defined.as_ptr()) }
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

    pub(crate) fn core(&self) -> &EnvironmentSettingsObjectCore {
        // SAFETY: The settings object is live.
        unsafe { EnvironmentSettingsObjectCore::of(self.0.non_null()) }
    }

    /// The global object of the settings object of a Window.
    fn window(&self) -> CppWindow {
        // SAFETY: The settings object keeps the Window alive.
        unsafe { CppWindow::from_raw(self.core().global_scope().as_ptr()) }
    }

    /// Whether the global object is a Window whose associated Document is not fully active.
    // AD-HOC: None of invoking a callback function, constructing one, or calling a user object's operation checks that
    //         the callback's realm can still run script, so a callback from a page that's been navigated away from (or
    //         an iframe that's been removed) would keep running wherever a live object holds it — a timer on the new
    //         page's Window, e.g., which lets the old page's code re-arm itself there and keep the whole old page
    //         alive. So the bindings refuse to call into a realm whose global object is a Window whose associated
    //         Document isn't fully active. See https://github.com/whatwg/webidl/issues/993.
    pub(crate) fn is_of_inactive_window(&self) -> bool {
        matches!(
            self.core().algorithms(),
            EnvironmentSettingsObjectAlgorithms::Window { .. }
        ) && self
            .window()
            .associated_document_if_any()
            .is_some_and(|document| !document.is_fully_active())
    }

    /// The global object of the settings object of a WorkerGlobalScope.
    fn worker_global_scope(&self) -> WorkerGlobalScopeRef {
        // SAFETY: The settings object keeps the WorkerGlobalScope alive.
        unsafe { WorkerGlobalScope::of(self.core().global_scope().as_ptr()) }
    }

    /// The client of the page of the Window or the worker.
    pub(crate) fn page_client(&self) -> CppPageClient {
        match self.core().algorithms() {
            EnvironmentSettingsObjectAlgorithms::Window { .. } => self.window().page_client(),
            _ => self.worker_global_scope().page().client(),
        }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-id
    pub(crate) fn id(&self) -> String {
        self.core().id().to_owned()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-global
    pub(crate) fn global_object(&self) -> Gc<Object> {
        // An environment settings object's Realm then has a [[GlobalObject]] field, which contains the environment
        // settings object's global object.
        self.realm().global_object()
    }

    /// https://w3c.github.io/hr-time/#dfn-current-high-resolution-time
    pub(crate) fn current_high_resolution_time(&self) -> f64 {
        // SAFETY: The settings object is live.
        unsafe { web_high_resolution_time_current_high_resolution_time(self.as_ptr()) }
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

    /// https://whatpr.org/html/13110/webappapis.html#secure-context
    pub(crate) fn is_secure_context(&self) -> bool {
        // 1. If environment is an environment settings object, then:
        // NB: Every environment of an agent is.
        // 1. Let global be environment's global object.
        match self.core().algorithms() {
            // 2. If global is a WorkerGlobalScope, then:
            EnvironmentSettingsObjectAlgorithms::Worker(_) => {
                let global = self.worker_global_scope();

                // AD-HOC: A service worker has no owners. Its registration requires a secure context and a potentially
                //         trustworthy script origin, so it is one.
                if global
                    .event_target()
                    .has_flag(EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE)
                {
                    return true;
                }

                // 1. If global's owner set[0]'s relevant settings object is a secure context, then return true.
                // NOTE: We only need to check the 0th item since they will necessarily all be consistent.
                if global.owner_set()[0].relevant_settings_object_is_secure_context() {
                    return true;
                }

                // 2. Return false.
                return false;
            }

            // 3. If global is a WorkletGlobalScope, then return true.
            // NOTE: Worklets can only be created in secure contexts.
            EnvironmentSettingsObjectAlgorithms::Worklet(_) => return true,
            EnvironmentSettingsObjectAlgorithms::Window { .. } => {}
        }

        // NB: LibWebCommon runs the remaining steps, which the Hub process also needs.
        let top_level_creation_url = self.core().top_level_creation_url();
        let top_level_creation_url = RustUrl::from_url(
            top_level_creation_url
                .as_ref()
                .expect("the settings object of a Window has a top-level creation URL"),
        );
        // SAFETY: The URL and the origin are lent for the call.
        match &*self.core().top_level_origin() {
            Some(origin) => FfiOrigin::with_origin(origin, |origin| unsafe {
                web_html_is_secure_context_given_top_level(&top_level_creation_url, Some(origin))
            }),
            None => unsafe { web_html_is_secure_context_given_top_level(&top_level_creation_url, None) },
        }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-has-cross-site-ancestor
    pub(crate) fn has_cross_site_ancestor(&self) -> bool {
        match self.core().algorithms() {
            EnvironmentSettingsObjectAlgorithms::Window { .. } => {
                window_environment_settings_object::has_cross_site_ancestor(&self.window())
            }
            EnvironmentSettingsObjectAlgorithms::Worker(worker) => {
                worker_environment_settings_object::has_cross_site_ancestor(&self.worker_global_scope(), worker)
            }
            EnvironmentSettingsObjectAlgorithms::Worklet(worklet) => worklet.has_cross_site_ancestor,
        }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-cross-origin-isolated-capability
    pub(crate) fn cross_origin_isolated_capability(&self) -> bool {
        match self.core().algorithms() {
            EnvironmentSettingsObjectAlgorithms::Window { .. } => {
                window_environment_settings_object::cross_origin_isolated_capability(
                    &self.window(),
                    self.core().agent_cluster_cross_origin_isolation_mode(),
                )
            }
            EnvironmentSettingsObjectAlgorithms::Worker(_) => {
                worker_environment_settings_object::cross_origin_isolated_capability(&self.worker_global_scope())
            }
            EnvironmentSettingsObjectAlgorithms::Worklet(worklet) => worklet.cross_origin_isolated_capability,
        }
    }

    /// The ID of the agent cluster of the settings object's agent, if it has one.
    pub(crate) fn agent_cluster(&self) -> Option<u64> {
        self.core().agent_cluster_id()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#is-origin-keyed
    // NB: The settings object must be that of a Window.
    pub(crate) fn agent_cluster_is_origin_keyed(&self) -> bool {
        self.core().agent_cluster_is_origin_keyed()
    }

    /// A Window reused by a navigation gets a new time origin. Keep the timing of the initial document so that
    /// events created in it can still report their original timestamps, even on their first read after navigation.
    pub(crate) fn record_initial_document_timing(&self) {
        let EnvironmentSettingsObjectAlgorithms::Window {
            initial_document_timing,
        } = self.core().algorithms()
        else {
            unreachable!("only a Window can be reused by a navigation");
        };
        initial_document_timing.get_or_init(|| InitialDocumentTiming {
            unsafe_replacement_time: unsafe_shared_current_time(),
            time_origin: self.time_origin(),
            cross_origin_isolated_capability: self.cross_origin_isolated_capability(),
        });
    }

    pub(crate) fn initial_document_timing(&self) -> Option<&InitialDocumentTiming> {
        let EnvironmentSettingsObjectAlgorithms::Window {
            initial_document_timing,
        } = self.core().algorithms()
        else {
            return None;
        };
        initial_document_timing.get()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-time-origin
    pub(crate) fn time_origin(&self) -> f64 {
        match self.core().algorithms() {
            EnvironmentSettingsObjectAlgorithms::Window { .. } => {
                window_environment_settings_object::time_origin(&self.window())
            }
            EnvironmentSettingsObjectAlgorithms::Worker(worker) => {
                worker_environment_settings_object::time_origin(&self.worker_global_scope(), worker)
            }
            EnvironmentSettingsObjectAlgorithms::Worklet(worklet) => worklet.time_origin,
        }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-settings-object-origin
    pub(crate) fn origin(&self) -> Origin {
        match self.core().algorithms() {
            EnvironmentSettingsObjectAlgorithms::Window { .. } => {
                window_environment_settings_object::origin(&self.window())
            }
            EnvironmentSettingsObjectAlgorithms::Worker(worker) => worker_environment_settings_object::origin(worker),
            EnvironmentSettingsObjectAlgorithms::Worklet(worklet) => worklet.origin.clone(),
        }
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-creation-url
    pub(crate) fn creation_url(&self) -> Url {
        self.core().creation_url().clone()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#concept-environment-top-level-origin
    pub(crate) fn top_level_origin(&self) -> Option<Origin> {
        self.core().top_level_origin().clone()
    }

    /// https://html.spec.whatwg.org/multipage/webappapis.html#api-base-url
    pub(crate) fn api_base_url(&self) -> Url {
        match self.core().algorithms() {
            EnvironmentSettingsObjectAlgorithms::Window { .. } => {
                window_environment_settings_object::api_base_url(&self.window())
            }
            EnvironmentSettingsObjectAlgorithms::Worker(_) => {
                worker_environment_settings_object::api_base_url(&self.worker_global_scope())
            }
            EnvironmentSettingsObjectAlgorithms::Worklet(worklet) => worklet.api_base_url.clone(),
        }
    }

    /// https://w3c.github.io/hr-time/#dfn-eso-current-wall-time
    pub(crate) fn current_wall_time(&self) -> f64 {
        // An environment settings object settingsObject's current wall time is the result of the following steps:

        // 1. Let unsafeWallTime be the wall clock's unsafe current time.
        let unsafe_wall_time = UnixDateTime::now().to_seconds_f64() * 1000.0;

        // 2. Return the result of calling coarsen time with unsafeWallTime and settingsObject's cross-origin isolated
        //    capability.
        coarsen_time(unsafe_wall_time, self.cross_origin_isolated_capability())
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#parse-a-url
    pub(crate) fn parse_url(&self, url: &Utf16String) -> Option<Url> {
        // 1. Let baseURL be environment's base URL, if environment is a Document object; otherwise environment's API
        //    base URL.
        let base_url = self.api_base_url();

        // 2. Return the result of applying the URL parser to url, with baseURL.
        domurl::parse(url.as_units(), Some(base_url.as_url_ref()), None)
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#encoding-parsing-a-url
    pub(crate) fn encoding_parse_url(&self, url: &Utf16String) -> Option<Url> {
        // 1. Let encoding be UTF-8.
        let mut encoding = "UTF-8";

        // 2. If environment is a Document object, then set encoding to environment's character encoding.

        // 3. Otherwise, if environment's relevant global object is a Window object, set encoding to environment's
        //    relevant global object's associated Document's character encoding.
        if matches!(
            self.core().algorithms(),
            EnvironmentSettingsObjectAlgorithms::Window { .. }
        ) {
            encoding = self.window().associated_document().character_encoding();
        }

        // 4. Let baseURL be environment's base URL, if environment is a Document object; otherwise environment's API
        //    base URL.
        let base_url = self.api_base_url();

        // 5. Return the result of applying the URL parser to url, with baseURL and encoding.
        domurl::parse(url.as_units(), Some(base_url.as_url_ref()), Some(encoding))
    }
}
