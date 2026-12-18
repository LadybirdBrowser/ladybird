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
use libfetch_rust::infrastructure::http::request::{Request, RequestPolicyContainer};
use liburl_rust::{RustUrl, Url};
use libweb_rust::dom::strings::equals_ignoring_ascii_case;

use crate::bindings::environment_settings_object::on_url;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::request::RequestPriority;
use crate::html::fetch_client::FetchClient;
use crate::html::policy_container::CppPolicyContainer;

pub use libweb_rust::html::link::RequestDestination as Destination;

/// https://fetch.spec.whatwg.org/#concept-request-initiator
///
/// NB: The values are those of Request::Initiator in LibFetch/Fetch/Infrastructure/HTTP/Requests.h.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum Initiator {
    Prefetch = 3,
}

/// https://fetch.spec.whatwg.org/#request-initiator-type
///
/// NB: The values are those of Request::InitiatorType in LibFetch/Fetch/Infrastructure/HTTP/Requests.h.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum InitiatorType {
    Css = 3,
    EarlyHint = 4,
    Link = 13,
    Script = 16,
    Other = 20,
}

/// https://fetch.spec.whatwg.org/#concept-request-parser-metadata
///
/// NB: Laid out as Request::ParserMetadata in LibFetch/Fetch/Infrastructure/HTTP/Requests.h.
#[repr(u8)]
#[derive(Clone, Copy)]
#[allow(dead_code, reason = "C++ passes parser-inserted")]
pub enum ParserMetadata {
    ParserInserted,
    NotParserInserted,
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
    fn web_fetch_request_create() -> *mut c_void;
    fn web_fetch_request_parsed_url(
        request: *mut c_void,
        url: *mut c_void,
        on_url: unsafe extern "C" fn(*mut c_void, *const RustUrl),
    );
    fn web_fetch_request_concept_destination(request: *mut c_void, destination: &mut Destination) -> bool;
    fn web_fetch_request_set_referrer_policy(request: *mut c_void, referrer_policy: u8);
    fn web_fetch_request_mode(request: *mut c_void) -> u8;
    fn web_fetch_request_set_mode(request: *mut c_void, mode: u8);
    fn web_fetch_request_credentials_mode(request: *mut c_void) -> u8;
    fn web_fetch_request_set_credentials_mode(request: *mut c_void, credentials_mode: u8);
    fn web_fetch_request_integrity_metadata(request: *mut c_void) -> usize;
    fn web_fetch_request_set_integrity_metadata(request: *mut c_void, integrity_metadata: usize);
    fn web_fetch_request_set_priority(request: *mut c_void, priority: u8);
    fn web_fetch_request_set_url(request: *mut c_void, url: *const RustUrl);
    fn web_fetch_request_set_client(request: *mut c_void, settings_object: *mut c_void);
    fn web_fetch_request_set_remote_client(request: *mut c_void, remote_settings: *mut c_void);
    fn web_fetch_request_set_destination(request: *mut c_void, destination: Destination);
    fn web_fetch_request_set_initiator(request: *mut c_void, initiator: Initiator);
    fn web_fetch_request_set_policy_container(request: *mut c_void, policy_container: *mut c_void);
    fn web_fetch_request_set_initiator_type(request: *mut c_void, initiator_type: InitiatorType);
    fn web_fetch_request_set_referrer_url(request: *mut c_void, referrer: *const RustUrl);
    fn web_fetch_request_set_cryptographic_nonce_metadata(request: *mut c_void, nonce: usize);
    fn web_fetch_request_set_parser_metadata(request: *mut c_void, parser_metadata: ParserMetadata);
    fn web_fetch_request_set_render_blocking(request: *mut c_void, render_blocking: bool);
    fn web_fetch_request_set_use_url_credentials(request: *mut c_void, use_url_credentials: bool);
    fn web_fetch_request_clone(request: *mut c_void) -> *mut c_void;
    fn web_fetch_request_done(request: *mut c_void) -> bool;
    fn web_fetch_request_set_header(request: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>);
    fn web_fetch_request_delete_header(request: *mut c_void, name: ak::Span<'_, u8>);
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
    /// A new request.
    pub(crate) fn create() -> Self {
        // SAFETY: LibWeb hands over a reference to a new request.
        unsafe { Self::adopt(web_fetch_request_create()) }
    }

    /// https://fetch.spec.whatwg.org/#concept-request-url
    pub(crate) fn parsed_url(&self) -> Url {
        let mut url: Option<Url> = None;
        // SAFETY: The request is live, and the URL outlives the call.
        unsafe { web_fetch_request_parsed_url(self.as_ptr(), (&raw mut url).cast(), on_url) };
        url.expect("a request has a URL")
    }

    /// https://fetch.spec.whatwg.org/#concept-request-destination
    pub(crate) fn concept_destination(&self) -> Option<Destination> {
        let mut destination = Destination::Audio;
        // SAFETY: The request is live.
        unsafe { web_fetch_request_concept_destination(self.as_ptr(), &mut destination) }.then_some(destination)
    }

    pub(crate) fn set_referrer_policy(&self, referrer_policy: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_referrer_policy(self.as_ptr(), referrer_policy) };
    }

    pub(crate) fn mode(&self) -> u8 {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_mode(self.as_ptr()) }
    }

    pub(crate) fn set_mode(&self, mode: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_mode(self.as_ptr(), mode) };
    }

    pub(crate) fn credentials_mode(&self) -> u8 {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_credentials_mode(self.as_ptr()) }
    }

    pub(crate) fn set_credentials_mode(&self, credentials_mode: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_credentials_mode(self.as_ptr(), credentials_mode) };
    }

    pub(crate) fn integrity_metadata(&self) -> Utf16String {
        // SAFETY: The request is live, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_fetch_request_integrity_metadata(self.as_ptr())) }
    }

    pub(crate) fn set_integrity_metadata(&self, integrity_metadata: &Utf16String) {
        // SAFETY: The request is live, and the string is lent for the call.
        unsafe { web_fetch_request_set_integrity_metadata(self.as_ptr(), integrity_metadata.raw_identity()) };
    }

    pub(crate) fn set_priority(&self, priority: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_priority(self.as_ptr(), priority) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-url
    pub(crate) fn set_url(&self, url: &Url) {
        // SAFETY: The request is live, and the URL is lent for the call.
        unsafe { web_fetch_request_set_url(self.as_ptr(), &RustUrl::from_url(url)) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-client
    pub(crate) fn set_client(&self, client: &FetchClient) {
        // SAFETY: The request and the client are live.
        unsafe {
            match client {
                FetchClient::SettingsObject(settings_object) => {
                    web_fetch_request_set_client(self.as_ptr(), settings_object.as_ptr());
                }
                FetchClient::Remote(settings) => {
                    web_fetch_request_set_remote_client(self.as_ptr(), settings.as_ptr());
                }
            }
        }
    }

    /// https://fetch.spec.whatwg.org/#concept-request-destination
    pub(crate) fn set_destination(&self, destination: Destination) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_destination(self.as_ptr(), destination) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-initiator
    pub(crate) fn set_initiator(&self, initiator: Initiator) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_initiator(self.as_ptr(), initiator) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-policy-container
    pub(crate) fn set_policy_container(&self, policy_container: &CppPolicyContainer) {
        // SAFETY: The request and the policy container are live.
        unsafe { web_fetch_request_set_policy_container(self.as_ptr(), policy_container.as_ptr()) };
    }

    /// https://fetch.spec.whatwg.org/#request-initiator-type
    pub(crate) fn set_initiator_type(&self, initiator_type: InitiatorType) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_initiator_type(self.as_ptr(), initiator_type) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-referrer
    pub(crate) fn set_referrer_url(&self, referrer: &Url) {
        // SAFETY: The request is live, and the referrer is lent for the call.
        unsafe { web_fetch_request_set_referrer_url(self.as_ptr(), &RustUrl::from_url(referrer)) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-nonce-metadata
    pub(crate) fn set_cryptographic_nonce_metadata(&self, nonce: &Utf16String) {
        // SAFETY: The request is live, and the nonce is lent for the call.
        unsafe { web_fetch_request_set_cryptographic_nonce_metadata(self.as_ptr(), nonce.raw_identity()) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-parser-metadata
    pub(crate) fn set_parser_metadata(&self, parser_metadata: ParserMetadata) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_parser_metadata(self.as_ptr(), parser_metadata) };
    }

    /// https://fetch.spec.whatwg.org/#request-render-blocking
    pub(crate) fn set_render_blocking(&self, render_blocking: bool) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_render_blocking(self.as_ptr(), render_blocking) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-use-url-credentials-flag
    pub(crate) fn set_use_url_credentials(&self, use_url_credentials: bool) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_use_url_credentials(self.as_ptr(), use_url_credentials) };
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
