/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::{Utf16String, Utf16StringUnits};
use libfetch_rust::Embedder;
use libfetch_rust::ffi::{FfiRequest, lend_request, request_from_ffi};
use libfetch_rust::infrastructure::http::request::{
    Destination as RecordDestination, Request, RequestPolicyContainer, ServiceWorkersMode,
};
use libhttp_rust::cache::CacheMode;
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::strings::equals_ignoring_ascii_case;

use crate::bindings::environment_settings_object::on_url;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::request::RequestPriority;
use crate::html::fetch_client::FetchClient;
use crate::html::policy_container::CppPolicyContainer;

pub use libweb_rust::html::link::RequestDestination as Destination;

pub(crate) use libfetch_rust::infrastructure::http::request::{Initiator, InitiatorType, ParserMetadata};

/// https://fetch.spec.whatwg.org/#concept-request-destination
pub(crate) fn destination_to_record(destination: Destination) -> RecordDestination {
    match destination {
        Destination::Audio => RecordDestination::Audio,
        Destination::AudioWorklet => RecordDestination::AudioWorklet,
        Destination::Document => RecordDestination::Document,
        Destination::Embed => RecordDestination::Embed,
        Destination::Font => RecordDestination::Font,
        Destination::Frame => RecordDestination::Frame,
        Destination::IFrame => RecordDestination::IFrame,
        Destination::Image => RecordDestination::Image,
        Destination::Json => RecordDestination::Json,
        Destination::Manifest => RecordDestination::Manifest,
        Destination::Object => RecordDestination::Object,
        Destination::PaintWorklet => RecordDestination::PaintWorklet,
        Destination::Report => RecordDestination::Report,
        Destination::Script => RecordDestination::Script,
        Destination::ServiceWorker => RecordDestination::ServiceWorker,
        Destination::SharedWorker => RecordDestination::SharedWorker,
        Destination::Style => RecordDestination::Style,
        Destination::Text => RecordDestination::Text,
        Destination::Track => RecordDestination::Track,
        Destination::Video => RecordDestination::Video,
        Destination::WebIdentity => RecordDestination::WebIdentity,
        Destination::Worker => RecordDestination::Worker,
        Destination::Xslt => RecordDestination::Xslt,
    }
}

/// The objects of LibWeb that the requests of the Fetch API refer to.
pub(crate) enum WebFetch {}

impl Embedder for WebFetch {
    type Client = FetchClient;
    type PolicyContainer = Rc<CppPolicyContainer>;
    type Body = CppBody;
}

/// A request of the Fetch API, https://fetch.spec.whatwg.org/#concept-request
pub(crate) type InfrastructureRequest = Request<WebFetch>;

unsafe extern "C" {
    fn web_fetch_request_materialize(
        request: &FfiRequest<'_>,
        settings_object: *mut c_void,
        remote_settings: *mut c_void,
        policy_container: *mut c_void,
        body: *mut c_void,
    ) -> *mut c_void;
    fn web_fetch_request_describe(
        request: *mut c_void,
        described: *mut c_void,
        on_request: unsafe extern "C" fn(*mut c_void, &FfiRequest<'_>),
    );
    fn web_fetch_request_has_body(request: *mut c_void) -> bool;
    fn web_fetch_request_parsed_url(
        request: *mut c_void,
        url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
    fn web_fetch_request_clone(request: *mut c_void) -> *mut c_void;
    fn web_fetch_request_done(request: *mut c_void) -> bool;
    fn web_fetch_request_set_header(request: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>);
    fn web_fetch_request_delete_header(request: *mut c_void, name: ak::Span<'_, u8>);
    fn web_fetch_request_set_service_workers_mode(request: *mut c_void, service_workers_mode: ServiceWorkersMode);
    fn web_fetch_request_set_cache_mode(request: *mut c_void, cache_mode: CacheMode);
    fn web_fetch_request_ref(request: *mut c_void);
    fn web_fetch_request_unref(request: *mut c_void);
}

/// https://fetch.spec.whatwg.org/#request-priority
pub(crate) fn request_priority_from_string(string: &Utf16String) -> Option<RequestPriority> {
    let is = |keyword: &str| equals_ignoring_ascii_case(string.as_units(), Utf16StringUnits::Ascii(keyword.as_bytes()));
    if is("high") {
        return Some(RequestPriority::High);
    }
    if is("low") {
        return Some(RequestPriority::Low);
    }
    if is("auto") {
        return Some(RequestPriority::Auto);
    }
    None
}

/// The request of LibFetch's C++ fetch engine that fetches the request.
pub(crate) fn materialize(request: &InfrastructureRequest) -> CppRequest {
    let (settings_object, remote_settings) = match &request.client {
        None => (core::ptr::null_mut(), core::ptr::null_mut()),
        Some(FetchClient::SettingsObject(settings_object)) => (settings_object.as_ptr(), core::ptr::null_mut()),
        Some(FetchClient::Remote(settings)) => (core::ptr::null_mut(), settings.as_ptr()),
    };
    let policy_container = match &request.policy_container {
        RequestPolicyContainer::Client => core::ptr::null_mut(),
        RequestPolicyContainer::PolicyContainer(policy_container) => policy_container.as_ptr(),
    };
    let body = request.body.as_ref().map_or(core::ptr::null_mut(), CppBody::as_ptr);
    lend_request(request, |ffi_request| {
        // SAFETY: The request lends its fields for the call, its client, policy container and body are live, and LibWeb
        //         hands over a reference to the new request.
        unsafe {
            CppRequest::adopt(web_fetch_request_materialize(
                ffi_request,
                settings_object,
                remote_settings,
                policy_container,
                body,
            ))
        }
    })
}

/// A request of the Fetch API with the fields of the request of LibFetch's C++ fetch engine, and the body.
/// NB: See web_fetch_request_describe() for the fields that do not cross.
///
/// # Safety
///
/// `request` must be a live request of LibFetch's C++ fetch engine.
pub(crate) unsafe fn describe(request: *mut c_void, body: Option<CppBody>) -> InfrastructureRequest {
    unsafe extern "C" fn on_request(described: *mut c_void, request: &FfiRequest<'_>) {
        // SAFETY: described is the request of the caller, and LibWeb lends the fields of the request for the call.
        unsafe {
            *described.cast::<Option<InfrastructureRequest>>() =
                Some(request_from_ffi(request, None, RequestPolicyContainer::Client, None));
        }
    }
    let mut described = None;
    // SAFETY: The caller passes a live request, and the described request outlives the call.
    unsafe { web_fetch_request_describe(request, (&raw mut described).cast(), on_request) };
    let mut described: InfrastructureRequest = described.expect("LibWeb lends the request");
    described.body = body;
    described
}

/// https://fetch.spec.whatwg.org/#concept-request
pub(crate) struct CppRequest(NonNull<c_void>);

// NB: The enumerations of requests cross as the index of their value in Fetch/Request.idl.
impl CppRequest {
    /// https://fetch.spec.whatwg.org/#concept-request-url
    pub(crate) fn parsed_url(&self) -> Url {
        let mut url: Option<Url> = None;
        // SAFETY: The request is live, and the URL outlives the call.
        unsafe { web_fetch_request_parsed_url(self.as_ptr(), (&raw mut url).cast(), on_url) };
        url.expect("a request has a URL")
    }

    /// # Safety
    ///
    /// `request` must be a request that LibWeb hands over a reference to.
    pub(crate) unsafe fn adopt(request: *mut c_void) -> Self {
        Self(NonNull::new(request).expect("LibWeb hands over a request"))
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// https://fetch.spec.whatwg.org/#concept-request-clone
    pub(crate) fn clone_request(&self) -> Self {
        // SAFETY: This holds a reference to the request, and LibWeb hands over a reference to the clone.
        unsafe { Self::adopt(web_fetch_request_clone(self.as_ptr())) }
    }

    /// Whether the body of the request is non-null, https://fetch.spec.whatwg.org/#concept-request-body
    pub(crate) fn has_body(&self) -> bool {
        // SAFETY: This holds a reference to the request.
        unsafe { web_fetch_request_has_body(self.0.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#done-flag
    pub(crate) fn done(&self) -> bool {
        // SAFETY: This holds a reference to the request.
        unsafe { web_fetch_request_done(self.0.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#request-service-workers-mode
    pub(crate) fn set_service_workers_mode(&self, service_workers_mode: ServiceWorkersMode) {
        // SAFETY: This holds a reference to the request.
        unsafe { web_fetch_request_set_service_workers_mode(self.0.as_ptr(), service_workers_mode) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-cache-mode
    pub(crate) fn set_cache_mode(&self, cache_mode: CacheMode) {
        // SAFETY: This holds a reference to the request.
        unsafe { web_fetch_request_set_cache_mode(self.0.as_ptr(), cache_mode) };
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-set
    pub(crate) fn set_header(&self, name: &[u8], value: &[u8]) {
        // SAFETY: This holds a reference to the request, and the name and the value are lent for the call.
        unsafe { web_fetch_request_set_header(self.0.as_ptr(), ak::Span::new(name), ak::Span::new(value)) };
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-delete
    pub(crate) fn delete_header(&self, name: &[u8]) {
        // SAFETY: This holds a reference to the request, and the name is lent for the call.
        unsafe { web_fetch_request_delete_header(self.0.as_ptr(), ak::Span::new(name)) };
    }
}

impl Clone for CppRequest {
    fn clone(&self) -> Self {
        // SAFETY: This holds a reference to the request, so it is live.
        unsafe { web_fetch_request_ref(self.0.as_ptr()) };
        Self(self.0)
    }
}

impl Drop for CppRequest {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the request, which it lets go of.
        unsafe { web_fetch_request_unref(self.0.as_ptr()) };
    }
}
