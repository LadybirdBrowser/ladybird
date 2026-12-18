/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Utf16String;
use core::convert::Infallible;

use libfetch_rust::Embedder;
use libfetch_rust::ffi::{FfiResponse, lend_response, response_from_ffi};
use libfetch_rust::infrastructure::http::response::Response;
use libjs_rust::api::{Gc, Realm, Trace, Value, Vm};
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::fetch::body_init::{XMLHttpRequestBodyInit, safely_extract_body};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::WebFetch;
use crate::fetch::request::ReferrerPolicy;
use crate::infra::json::serialize_a_javascript_value_to_json_bytes;

/// A response of the Fetch API, https://fetch.spec.whatwg.org/#concept-response
pub(crate) type InfrastructureResponse = Response<WebFetch>;

/// The fields of a response of the Fetch API other than its body, which the response of LibFetch's C++ fetch engine
/// that they were read from keeps. Unlike a response, they refer to no cell.
/// NB: The engine only gives the type "error" to a network error, which has no body, so the fields are those of a
///     network error exactly when the response is one.
pub(crate) enum WithoutBody {}

impl Embedder for WithoutBody {
    type Client = ();
    type PolicyContainer = ();
    type Body = Infallible;
}

/// https://fetch.spec.whatwg.org/#concept-response
pub(crate) type ResponseFields = Response<WithoutBody>;

unsafe extern "C" {
    fn web_fetch_response_materialize(response: &FfiResponse<'_>, body: *mut c_void) -> *mut c_void;
    fn web_fetch_response_describe(
        response: *mut c_void,
        described: *mut c_void,
        on_response: unsafe extern "C" fn(*mut c_void, &FfiResponse<'_>, *mut c_void),
    );
    fn web_fetch_response_body(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_unsafe_body(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_body_length(response: *mut c_void, out_length: *mut u64) -> bool;
    fn web_fetch_response_body_source(
        response: *mut c_void,
        bytes: *mut c_void,
        on_bytes: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) -> bool;
    fn web_fetch_response_clone(settings_object: *mut c_void, response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_has_content_coding(response: *mut c_void) -> bool;
    fn web_fetch_response_unsafe_response(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_parse_referrer_policy(response: *mut c_void) -> u8;
}

unsafe extern "C" fn on_bytes(bytes: *mut c_void, lent: ak::Span<'_, u8>) {
    // SAFETY: bytes is the vector of the caller, and LibWeb lends the bytes for the call.
    unsafe { *bytes.cast::<Vec<u8>>() = lent.as_slice().to_vec() };
}

/// The MIME type whose serialization LibWeb hands over, if it is not null.
///
/// # Safety
///
/// `serialized` must be 0 or the raw serialization of a MIME type that LibWeb hands over.
pub(crate) unsafe fn mime_type_if_not_null(serialized: usize) -> Option<MimeType> {
    // SAFETY: Guaranteed by the caller.
    let serialized = unsafe { string_if_not_null(serialized) }?;
    let code_points: Vec<char> = char::decode_utf16(serialized.to_utf16().iter().copied())
        .map(|code_point| code_point.expect("the serialization of a MIME type is well-formed"))
        .collect();
    Some(MimeType::parse(&code_points).expect("the serialization of a MIME type parses"))
}

/// # Safety
///
/// `string` must be 0 or a raw string that LibWeb hands over.
unsafe fn string_if_not_null(string: usize) -> Option<Utf16String> {
    // SAFETY: The caller passes a raw string that LibWeb hands over.
    (string != 0).then(|| unsafe { Utf16String::from_raw_owned(string) })
}

/// https://fetch.spec.whatwg.org/#concept-response
#[derive(Clone, Trace)]
pub(crate) struct CppResponseView(CppCell);

impl CppResponseView {
    pub(crate) fn from_lent(response: &LentCppCell<cpp_class::ResponseView>) -> Self {
        Self(CppCell::from_lent(response))
    }

    /// # Safety
    ///
    /// `response` must be a live response view.
    pub(crate) unsafe fn from_raw(response: *mut c_void) -> Self {
        // SAFETY: The caller passes a live response view.
        Self(unsafe { CppCell::from_raw(response) })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// A response of LibFetch's C++ fetch engine with the fields of the response of the Fetch API.
    pub(crate) fn materialize(response: &InfrastructureResponse) -> Self {
        let body = response.body.as_ref().map_or(core::ptr::null_mut(), CppBody::as_ptr);
        lend_response(response, |ffi_response| {
            // SAFETY: The response lends its fields for the call, its body is live, and LibWeb returns a live response.
            unsafe { Self::from_raw(web_fetch_response_materialize(ffi_response, body)) }
        })
    }

    /// A response of the Fetch API with the fields of this response, and its body.
    /// NB: See web_fetch_response_describe() for the fields that do not cross.
    pub(crate) fn describe(&self) -> InfrastructureResponse {
        unsafe extern "C" fn on_response(described: *mut c_void, response: &FfiResponse<'_>, body: *mut c_void) {
            // SAFETY: described is the response of the caller, LibWeb lends the fields of the response for the call, and
            //         the body is null or the live body of the response.
            unsafe {
                let body = (!body.is_null()).then(|| CppBody::from_raw(body));
                *described.cast::<Option<InfrastructureResponse>>() = Some(response_from_ffi(response, body));
            }
        }
        let mut described = None;
        // SAFETY: The response is live, and the described response outlives the call.
        unsafe { web_fetch_response_describe(self.as_ptr(), (&raw mut described).cast(), on_response) };
        described.expect("LibWeb lends the response")
    }

    /// The fields of this response other than its body.
    /// NB: See web_fetch_response_describe() for the fields that do not cross.
    pub(crate) fn describe_without_body(&self) -> ResponseFields {
        unsafe extern "C" fn on_response(described: *mut c_void, response: &FfiResponse<'_>, _body: *mut c_void) {
            // SAFETY: described is the fields of the caller, and LibWeb lends the fields of the response for the call.
            unsafe { *described.cast::<Option<ResponseFields>>() = Some(response_from_ffi(response, None)) };
        }
        let mut described = None;
        // SAFETY: The response is live, and the described fields outlive the call.
        unsafe { web_fetch_response_describe(self.as_ptr(), (&raw mut described).cast(), on_response) };
        described.expect("LibWeb lends the response")
    }

    /// https://fetch.spec.whatwg.org/#concept-response-body
    pub(crate) fn body(&self) -> Option<CppBody> {
        // SAFETY: The response is live, and LibWeb returns null or its live body.
        let body = unsafe { web_fetch_response_body(self.as_ptr()) };
        // SAFETY: A body that LibWeb returns is live.
        (!body.is_null()).then(|| unsafe { CppBody::from_raw(body) })
    }

    /// The length of the body of the response, which the body itself may not know.
    /// https://fetch.spec.whatwg.org/#concept-body-total-bytes
    pub(crate) fn body_length(&self) -> Option<u64> {
        let mut length = 0;
        // SAFETY: The response is live, and the length outlives the call.
        unsafe { web_fetch_response_body_length(self.as_ptr(), &raw mut length) }.then_some(length)
    }

    /// The bytes that are the source of the body of the response, if it has one.
    /// https://fetch.spec.whatwg.org/#concept-body-source
    pub(crate) fn body_source(&self) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        // SAFETY: The response is live, and the bytes outlive the call.
        unsafe { web_fetch_response_body_source(self.as_ptr(), (&raw mut bytes).cast(), on_bytes) }.then_some(bytes)
    }

    /// The body of the response's unsafe response,
    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#unsafe-response
    pub(crate) fn unsafe_body(&self) -> Option<CppBody> {
        // SAFETY: The response is live, and LibWeb returns null or its live body.
        let body = unsafe { web_fetch_response_unsafe_body(self.as_ptr()) };
        // SAFETY: A body that LibWeb returns is live.
        (!body.is_null()).then(|| unsafe { CppBody::from_raw(body) })
    }

    /// A copy of the response, https://fetch.spec.whatwg.org/#concept-response-clone
    pub(crate) fn clone_response(&self, realm: Gc<Realm>) -> Self {
        let settings_object = settings_object_of_realm(Vm::of_this_thread(), realm);
        // SAFETY: The settings object and the response are live, and LibWeb returns a live clone.
        unsafe { Self::from_raw(web_fetch_response_clone(settings_object.as_ptr(), self.as_ptr())) }
    }

    /// Whether the body has a content coding, i.e. Content-Encoding names a coding other than identity. That's read from
    /// the unfiltered headers, which still hold Content-Encoding when a CORS filter leaves it out.
    pub(crate) fn has_content_coding(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_has_content_coding(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#unsafe-response
    pub(crate) fn unsafe_response(&self) -> Self {
        // SAFETY: The response is live, and LibWeb returns a live response.
        unsafe { Self::from_raw(web_fetch_response_unsafe_response(self.as_ptr())) }
    }

    /// https://w3c.github.io/webappsec-referrer-policy/#parse-referrer-policy-from-header
    pub(crate) fn parse_referrer_policy(&self) -> ReferrerPolicy {
        // SAFETY: The response is live.
        ReferrerPolicy::from_index(unsafe { web_fetch_response_parse_referrer_policy(self.as_ptr()) })
    }
}

/// The body that steps 1 and 2 of https://fetch.spec.whatwg.org/#dom-response-json extract from the JSON serialization
/// of the data, or what serializing it throws.
pub(crate) fn extract_json_body(vm: &Vm, realm: Gc<Realm>, data: Value) -> WebIdlResult<CppBody> {
    // 1. Let bytes the result of running serialize a JavaScript value to JSON bytes on data.
    let bytes = serialize_a_javascript_value_to_json_bytes(vm, realm, data)?;

    // 2. Let body be the result of extracting bytes.
    // NB: Extracting a byte sequence cannot throw.
    Ok(safely_extract_body(realm, &XMLHttpRequestBodyInit::Bytes(bytes)).body)
}
