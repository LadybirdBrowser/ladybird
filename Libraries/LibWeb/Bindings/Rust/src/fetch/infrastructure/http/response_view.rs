/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, Trace, Value, Vm, call};
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::body_init::{XMLHttpRequestBodyInit, safely_extract_body};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::header_list::CppHeaderList;

unsafe extern "C" {
    fn web_fetch_response_create_for_init(
        status: u16,
        status_message: ak::Span<'_, u8>,
        header_list: *mut c_void,
        body: *mut c_void,
    ) -> *mut c_void;
    fn web_fetch_response_create_error() -> *mut c_void;
    fn web_fetch_response_create_redirect(status: u16, location: ak::Span<'_, u8>) -> *mut c_void;
    fn web_fetch_response_header_list(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_type(response: *mut c_void) -> u8;
    fn web_fetch_response_redirected(response: *mut c_void) -> bool;
    fn web_fetch_response_body(response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_clone(realm: *mut c_void, response: *mut c_void) -> *mut c_void;
    fn web_fetch_response_is_network_error(response: *mut c_void) -> bool;
    fn web_fetch_response_aborted(response: *mut c_void) -> bool;
    fn web_fetch_response_status(response: *mut c_void) -> u16;
    fn web_fetch_response_status_message(
        response: *mut c_void,
        bytes: *mut c_void,
        on_bytes: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    );
    fn web_fetch_response_get_header(
        response: *mut c_void,
        name: ak::Span<'_, u8>,
        bytes: *mut c_void,
        on_bytes: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    ) -> bool;
    fn web_fetch_response_sort_and_combine(
        response: *mut c_void,
        headers: *mut c_void,
        on_header: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, u8>),
    );
    fn web_fetch_response_extract_length(response: *mut c_void, out_length: *mut u64) -> bool;
    fn web_fetch_response_has_content_coding(response: *mut c_void) -> bool;
    fn web_fetch_response_is_cors_same_origin(response: *mut c_void) -> bool;
    fn web_fetch_response_extract_mime_type(response: *mut c_void) -> usize;
    fn web_fetch_response_url(response: *mut c_void, exclude_fragment: bool) -> usize;
    fn web_fetch_response_has_body(response: *mut c_void) -> bool;
    fn web_fetch_response_network_error_message(response: *mut c_void) -> usize;
}

unsafe extern "C" fn on_bytes(bytes: *mut c_void, lent: ak::Span<'_, u8>) {
    // SAFETY: bytes is the vector of the caller, and LibWeb lends the bytes for the call.
    unsafe { *bytes.cast::<Vec<u8>>() = lent.as_slice().to_vec() };
}

unsafe extern "C" fn on_header(headers: *mut c_void, name: ak::Span<'_, u8>, value: ak::Span<'_, u8>) {
    // SAFETY: headers is the list of the caller, and LibWeb lends the name and the value for the call.
    unsafe {
        (*headers.cast::<Vec<(Vec<u8>, Vec<u8>)>>()).push((name.as_slice().to_vec(), value.as_slice().to_vec()));
    }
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

    /// A new response with the status, the status message, the header list and the body, as steps 3 to 6 of
    /// https://fetch.spec.whatwg.org/#initialize-a-response set them.
    pub(crate) fn create_for_init(
        status: u16,
        status_message: &[u8],
        header_list: &CppHeaderList,
        body: Option<&CppBody>,
    ) -> Self {
        // SAFETY: The header list and the body are live, the status message is lent for the call, and LibWeb returns a
        //         live response.
        unsafe {
            Self::from_raw(web_fetch_response_create_for_init(
                status,
                ak::Span::new(status_message),
                header_list.as_ptr(),
                body.map_or(core::ptr::null_mut(), CppBody::as_ptr),
            ))
        }
    }

    /// The network error of Response.error(), https://fetch.spec.whatwg.org/#dom-response-error
    pub(crate) fn create_error() -> Self {
        // SAFETY: LibWeb returns a live response.
        unsafe { Self::from_raw(web_fetch_response_create_error()) }
    }

    /// A new response whose status is the status and whose header list holds the `Location` header, as steps 5 to 7 of
    /// https://fetch.spec.whatwg.org/#dom-response-redirect set them.
    pub(crate) fn create_redirect(status: u16, location: &[u8]) -> Self {
        // SAFETY: The location is lent for the call, and LibWeb returns a live response.
        unsafe { Self::from_raw(web_fetch_response_create_redirect(status, ak::Span::new(location))) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-header-list
    pub(crate) fn header_list(&self) -> CppHeaderList {
        // SAFETY: The response is live, and LibWeb hands over a reference to its header list.
        unsafe { CppHeaderList::adopt(web_fetch_response_header_list(self.as_ptr())) }
    }

    /// The index of the type of the response in the ResponseType enumeration, https://fetch.spec.whatwg.org/#concept-response-type
    pub(crate) fn response_type(&self) -> u8 {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_type(self.as_ptr()) }
    }

    /// Whether the URL list of the response has more than one item.
    pub(crate) fn redirected(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_redirected(self.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-body
    pub(crate) fn body(&self) -> Option<CppBody> {
        // SAFETY: The response is live, and LibWeb returns null or its live body.
        let body = unsafe { web_fetch_response_body(self.as_ptr()) };
        // SAFETY: A body that LibWeb returns is live.
        (!body.is_null()).then(|| unsafe { CppBody::from_raw(body) })
    }

    /// A copy of the response, https://fetch.spec.whatwg.org/#concept-response-clone
    pub(crate) fn clone_response(&self, realm: Gc<Realm>) -> Self {
        // SAFETY: The realm and the response are live, and LibWeb returns a live clone.
        unsafe { Self::from_raw(web_fetch_response_clone(realm.as_ptr().cast(), self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-network-error
    pub(crate) fn is_network_error(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_is_network_error(self.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-aborted
    pub(crate) fn aborted(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_aborted(self.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-status
    pub(crate) fn status(&self) -> u16 {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_status(self.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-status-message
    pub(crate) fn status_message(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        // SAFETY: The response is live, and the bytes outlive the call.
        unsafe { web_fetch_response_status_message(self.as_ptr(), (&raw mut bytes).cast(), on_bytes) };
        bytes
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-get
    pub(crate) fn get_header(&self, name: &[u8]) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        // SAFETY: The response is live, the name is lent for the call, and the bytes outlive it.
        unsafe { web_fetch_response_get_header(self.as_ptr(), ak::Span::new(name), (&raw mut bytes).cast(), on_bytes) }
            .then_some(bytes)
    }

    /// https://fetch.spec.whatwg.org/#concept-header-list-sort-and-combine
    pub(crate) fn sort_and_combine(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut headers = Vec::new();
        // SAFETY: The response is live, and the headers outlive the call.
        unsafe { web_fetch_response_sort_and_combine(self.as_ptr(), (&raw mut headers).cast(), on_header) };
        headers
    }

    /// https://fetch.spec.whatwg.org/#header-list-extract-a-length
    pub(crate) fn extract_length(&self) -> Option<u64> {
        let mut length = 0;
        // SAFETY: The response is live, and the length outlives the call.
        unsafe { web_fetch_response_extract_length(self.as_ptr(), &raw mut length) }.then_some(length)
    }

    /// Whether the body has a content coding, i.e. Content-Encoding names a coding other than identity. That's read from
    /// the unfiltered headers, which still hold Content-Encoding when a CORS filter leaves it out.
    pub(crate) fn has_content_coding(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_has_content_coding(self.as_ptr()) }
    }

    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cors-same-origin
    pub(crate) fn is_cors_same_origin(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_is_cors_same_origin(self.as_ptr()) }
    }

    /// https://fetch.spec.whatwg.org/#concept-header-extract-mime-type
    pub(crate) fn extract_mime_type(&self) -> Option<MimeType> {
        // SAFETY: The response is live, and LibWeb hands over 0 or the serialization of the MIME type.
        unsafe { mime_type_if_not_null(web_fetch_response_extract_mime_type(self.as_ptr())) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-url
    pub(crate) fn url(&self, exclude_fragment: bool) -> Option<Utf16String> {
        // SAFETY: The response is live, and LibWeb hands over 0 or the serialization of the URL.
        unsafe { string_if_not_null(web_fetch_response_url(self.as_ptr(), exclude_fragment)) }
    }

    /// https://fetch.spec.whatwg.org/#concept-response-body
    pub(crate) fn has_body(&self) -> bool {
        // SAFETY: The response is live.
        unsafe { web_fetch_response_has_body(self.as_ptr()) }
    }

    pub(crate) fn network_error_message(&self) -> Option<Utf16String> {
        // SAFETY: The response is live, and LibWeb hands over 0 or the message.
        unsafe { string_if_not_null(web_fetch_response_network_error_message(self.as_ptr())) }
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

// https://infra.spec.whatwg.org/#serialize-a-javascript-value-to-a-json-string
fn serialize_a_javascript_value_to_a_json_string(vm: &Vm, realm: Gc<Realm>, value: Value) -> WebIdlResult<String> {
    // 1. Let result be ? Call(%JSON.stringify%, undefined, « value »).
    let json_stringify = Value::from_object(realm.intrinsics().json_stringify_function().upcast::<Object>());
    let result = call(vm, json_stringify, Value::UNDEFINED, &[value])?;

    // 2. If result is undefined, then throw a TypeError.
    if result.is_undefined() {
        return Err(Exception::type_error(
            "Result of stringifying value must not be undefined",
        ));
    }

    // 3. Assert: result is a string.
    assert!(result.is_string());

    // 4. Return result.
    Ok(result.as_string().to_utf8())
}

// https://infra.spec.whatwg.org/#serialize-a-javascript-value-to-json-bytes
fn serialize_a_javascript_value_to_json_bytes(vm: &Vm, realm: Gc<Realm>, value: Value) -> WebIdlResult<Vec<u8>> {
    // 1. Let string be the result of serializing a JavaScript value to a JSON string given value.
    let string = serialize_a_javascript_value_to_a_json_string(vm, realm, value)?;

    // 2. Return the result of running UTF-8 encode on string.
    Ok(string.into_bytes())
}
