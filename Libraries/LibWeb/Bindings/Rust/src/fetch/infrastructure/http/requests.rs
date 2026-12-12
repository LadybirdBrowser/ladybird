/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Vm};
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::header_list::CppHeaderList;
use crate::fetch::infrastructure::http::response_view::mime_type_if_not_null;

/// A yes-or-no state of a request that Rust asks C++ for, see web_fetch_request_flag().
/// NB: Laid out as RequestFlag in Fetch/Request.cpp.
#[repr(u8)]
#[derive(Clone, Copy)]
enum RequestFlag {
    HasBody,
    MethodIsGetOrHead,
    MethodIsCorsSafelisted,
    Keepalive,
    ReloadNavigation,
    HistoryNavigation,
}

unsafe extern "C" {
    fn web_fetch_request_create() -> *mut c_void;
    fn web_fetch_request_create_with_parsed_url(
        settings_object: *mut c_void,
        input: usize,
        out_request: *mut *mut c_void,
    ) -> u8;
    fn web_fetch_request_initialize_from(
        request: *mut c_void,
        input: *mut c_void,
        settings_object: *mut c_void,
        no_traversable: bool,
    );
    fn web_fetch_request_reset_for_non_empty_init(request: *mut c_void);
    fn web_fetch_request_set_referrer_from_init(
        request: *mut c_void,
        settings_object: *mut c_void,
        referrer: usize,
    ) -> bool;
    fn web_fetch_request_header_list(request: *mut c_void) -> *mut c_void;
    fn web_fetch_request_extract_mime_type(request: *mut c_void) -> usize;
    fn web_fetch_request_flag(request: *mut c_void, flag: RequestFlag) -> bool;
    fn web_fetch_request_set_body(request: *mut c_void, body: *mut c_void);
    fn web_fetch_request_method(
        request: *mut c_void,
        bytes: *mut c_void,
        on_bytes: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    fn web_fetch_request_set_method(request: *mut c_void, method: ak::Span<'_, u8>);
    fn web_fetch_request_url(request: *mut c_void) -> usize;
    fn web_fetch_request_destination(request: *mut c_void) -> u8;
    fn web_fetch_request_referrer(request: *mut c_void) -> usize;
    fn web_fetch_request_referrer_policy(request: *mut c_void) -> u8;
    fn web_fetch_request_set_referrer_policy(request: *mut c_void, referrer_policy: u8);
    fn web_fetch_request_mode(request: *mut c_void) -> u8;
    fn web_fetch_request_set_mode(request: *mut c_void, mode: u8);
    fn web_fetch_request_credentials_mode(request: *mut c_void) -> u8;
    fn web_fetch_request_set_credentials_mode(request: *mut c_void, credentials_mode: u8);
    fn web_fetch_request_cache_mode(request: *mut c_void) -> u8;
    fn web_fetch_request_set_cache_mode(request: *mut c_void, cache_mode: u8);
    fn web_fetch_request_redirect_mode(request: *mut c_void) -> u8;
    fn web_fetch_request_set_redirect_mode(request: *mut c_void, redirect_mode: u8);
    fn web_fetch_request_integrity_metadata(request: *mut c_void) -> usize;
    fn web_fetch_request_set_integrity_metadata(request: *mut c_void, integrity_metadata: usize);
    fn web_fetch_request_set_keepalive(request: *mut c_void, keepalive: bool);
    fn web_fetch_request_set_priority(request: *mut c_void, priority: u8);
    fn web_fetch_request_set_use_cors_preflight(request: *mut c_void);
    fn web_fetch_request_clone(request: *mut c_void) -> *mut c_void;
    fn web_fetch_request_done(request: *mut c_void) -> bool;
    fn web_fetch_request_set_header(request: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>);
    fn web_fetch_request_delete_header(request: *mut c_void, name: ak::Span<'_, u8>);
    fn web_fetch_request_ref(request: *mut c_void);
    fn web_fetch_request_unref(request: *mut c_void);
}

unsafe extern "C" fn on_bytes(bytes: *mut c_void, lent: ak::Span<'_, u8>) {
    // SAFETY: bytes is the vector of the caller, and LibWeb lends the bytes for the call.
    unsafe { *bytes.cast::<Vec<u8>>() = lent.as_slice().to_vec() };
}

/// Why parsing the URL of a request failed.
pub(crate) enum ParseUrlError {
    Failure,
    IncludesCredentials,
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

    /// A new request whose URL is the result of parsing the input with the API base URL of the principal settings
    /// object of the realm.
    pub(crate) fn create_with_parsed_url(realm: Gc<Realm>, input: &Utf16String) -> Result<Self, ParseUrlError> {
        let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
        let mut request = core::ptr::null_mut();
        // SAFETY: The settings object is live, the input is lent for the call, and LibWeb hands over a reference to the
        //         request when it succeeds.
        match unsafe {
            web_fetch_request_create_with_parsed_url(settings_object.as_ptr(), input.raw_identity(), &raw mut request)
        } {
            // SAFETY: LibWeb handed over a reference to the request.
            0 => Ok(unsafe { Self::adopt(request) }),
            1 => Err(ParseUrlError::Failure),
            _ => Err(ParseUrlError::IncludesCredentials),
        }
    }

    /// Sets the properties of this new request that step 12 of the Request constructor steps sets from the input
    /// request, https://fetch.spec.whatwg.org/#dom-request
    pub(crate) fn initialize_from(&self, input: &CppRequest, realm: Gc<Realm>, no_traversable: bool) {
        let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
        // SAFETY: The requests and the settings object are live.
        unsafe {
            web_fetch_request_initialize_from(self.as_ptr(), input.as_ptr(), settings_object.as_ptr(), no_traversable);
        };
    }

    /// Step 13 of the Request constructor steps, https://fetch.spec.whatwg.org/#dom-request
    pub(crate) fn reset_for_non_empty_init(&self) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_reset_for_non_empty_init(self.as_ptr()) };
    }

    /// Step 14.3 of the Request constructor steps, https://fetch.spec.whatwg.org/#dom-request, or false where it throws.
    pub(crate) fn set_referrer_from_init(&self, realm: Gc<Realm>, referrer: &Utf16String) -> bool {
        let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
        // SAFETY: The request and the settings object are live, and the referrer is lent for the call.
        unsafe {
            web_fetch_request_set_referrer_from_init(self.as_ptr(), settings_object.as_ptr(), referrer.raw_identity())
        }
    }

    /// The result of extracting a MIME type from the request's header list,
    /// https://fetch.spec.whatwg.org/#concept-header-extract-mime-type
    pub(crate) fn extract_mime_type(&self) -> Option<MimeType> {
        // SAFETY: The request is live, and LibWeb hands over 0 or the serialization of the MIME type.
        unsafe { mime_type_if_not_null(web_fetch_request_extract_mime_type(self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-request-header-list
    pub(crate) fn header_list(&self) -> CppHeaderList {
        // SAFETY: The request is live, and LibWeb hands over a reference to its header list.
        unsafe { CppHeaderList::adopt(web_fetch_request_header_list(self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-request-body
    pub(crate) fn has_body(&self) -> bool {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_flag(self.as_ptr(), RequestFlag::HasBody) }
    }

    /// Sets the body of the request to the body that the source and the length of the body make.
    pub(crate) fn set_body(&self, body: &CppBody) {
        // SAFETY: The request and the body are live.
        unsafe { web_fetch_request_set_body(self.as_ptr(), body.as_ptr()) };
    }

    /// https://fetch.spec.whatwg.org/#concept-request-method
    pub(crate) fn method(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        // SAFETY: The request is live, and the bytes outlive the call.
        unsafe { web_fetch_request_method(self.as_ptr(), (&raw mut bytes).cast(), on_bytes) };
        bytes
    }

    pub(crate) fn set_method(&self, method: &[u8]) {
        // SAFETY: The request is live, and the method is lent for the call.
        unsafe { web_fetch_request_set_method(self.as_ptr(), ak::Span::new(method)) };
    }

    pub(crate) fn method_is_get_or_head(&self) -> bool {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_flag(self.as_ptr(), RequestFlag::MethodIsGetOrHead) }
    }

    /// https://fetch.spec.whatwg.org/#cors-safelisted-method
    pub(crate) fn method_is_cors_safelisted(&self) -> bool {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_flag(self.as_ptr(), RequestFlag::MethodIsCorsSafelisted) }
    }

    /// The URL of the request, serialized.
    pub(crate) fn url(&self) -> Utf16String {
        // SAFETY: The request is live, and LibWeb hands over the serialization.
        unsafe { Utf16String::from_raw_owned(web_fetch_request_url(self.as_ptr())) }
    }

    pub(crate) fn destination(&self) -> u8 {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_destination(self.as_ptr()) }
    }

    /// The value of the referrer getter of a Request object with this request, https://fetch.spec.whatwg.org/#dom-request-referrer
    pub(crate) fn referrer(&self) -> Utf16String {
        // SAFETY: The request is live, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_fetch_request_referrer(self.as_ptr())) }
    }

    pub(crate) fn referrer_policy(&self) -> u8 {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_referrer_policy(self.as_ptr()) }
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

    pub(crate) fn cache_mode(&self) -> u8 {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_cache_mode(self.as_ptr()) }
    }

    pub(crate) fn set_cache_mode(&self, cache_mode: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_cache_mode(self.as_ptr(), cache_mode) };
    }

    pub(crate) fn redirect_mode(&self) -> u8 {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_redirect_mode(self.as_ptr()) }
    }

    pub(crate) fn set_redirect_mode(&self, redirect_mode: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_redirect_mode(self.as_ptr(), redirect_mode) };
    }

    pub(crate) fn integrity_metadata(&self) -> Utf16String {
        // SAFETY: The request is live, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_fetch_request_integrity_metadata(self.as_ptr())) }
    }

    pub(crate) fn set_integrity_metadata(&self, integrity_metadata: &Utf16String) {
        // SAFETY: The request is live, and the string is lent for the call.
        unsafe { web_fetch_request_set_integrity_metadata(self.as_ptr(), integrity_metadata.raw_identity()) };
    }

    pub(crate) fn keepalive(&self) -> bool {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_flag(self.as_ptr(), RequestFlag::Keepalive) }
    }

    pub(crate) fn set_keepalive(&self, keepalive: bool) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_keepalive(self.as_ptr(), keepalive) };
    }

    pub(crate) fn reload_navigation(&self) -> bool {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_flag(self.as_ptr(), RequestFlag::ReloadNavigation) }
    }

    pub(crate) fn history_navigation(&self) -> bool {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_flag(self.as_ptr(), RequestFlag::HistoryNavigation) }
    }

    pub(crate) fn set_priority(&self, priority: u8) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_priority(self.as_ptr(), priority) };
    }

    /// https://fetch.spec.whatwg.org/#use-cors-preflight-flag
    pub(crate) fn set_use_cors_preflight(&self) {
        // SAFETY: The request is live.
        unsafe { web_fetch_request_set_use_cors_preflight(self.as_ptr()) };
    }

    /// A copy of the request, https://fetch.spec.whatwg.org/#concept-request-clone
    pub(crate) fn clone_request(&self) -> Self {
        // SAFETY: The request is live, and LibWeb hands over a reference to its clone.
        unsafe { Self::adopt(web_fetch_request_clone(self.as_ptr())) }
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
