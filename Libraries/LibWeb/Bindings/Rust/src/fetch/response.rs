/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Response, https://fetch.spec.whatwg.org/#response-class

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use liburl_rust::url::ExcludeFragment;

use crate::bindings::conversions::{ByteString, UsvString};
use crate::bindings::environment_settings_object::current_settings_object;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::fetch::body::{self, ConsumeBodyType};
use crate::fetch::body_init::{BodyInit, BodyWithType, extract_body};
use crate::fetch::headers::{Guard, Headers, HeadersHeaderList, HeadersInit, isomorphic_encode};
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::header_list::CppHeaderList;
use crate::fetch::infrastructure::http::response_view::{CppResponseView, extract_json_body};
use crate::streams::readable_stream::ReadableStream;

// https://fetch.spec.whatwg.org/#responsetype
#[derive(Clone, Copy)]
pub(crate) enum ResponseType {
    Basic,
    Cors,
    Default,
    Error,
    Opaque,
    Opaqueredirect,
}

impl ResponseType {
    pub(crate) fn from_index(index: u8) -> Self {
        match index {
            0 => Self::Basic,
            1 => Self::Cors,
            2 => Self::Default,
            3 => Self::Error,
            4 => Self::Opaque,
            _ => Self::Opaqueredirect,
        }
    }
}

// https://fetch.spec.whatwg.org/#responseinit
pub(crate) struct ResponseInit {
    pub(crate) status: u16,
    pub(crate) status_text: ByteString,
    pub(crate) headers: Option<HeadersInit>,
}

// https://fetch.spec.whatwg.org/#null-body-status
fn is_null_body_status(status: u16) -> bool {
    // A null body status is a status that is 101, 103, 204, 205, or 304.
    matches!(status, 101 | 103 | 204 | 205 | 304)
}

// https://fetch.spec.whatwg.org/#ok-status
pub(crate) fn is_ok_status(status: u16) -> bool {
    // An ok status is a status in the range 200 to 299, inclusive.
    (200..=299).contains(&status)
}

// https://fetch.spec.whatwg.org/#redirect-status
fn is_redirect_status(status: u16) -> bool {
    // A redirect status is a status that is 301, 302, 303, 307, or 308.
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

// https://httpwg.org/specs/rfc9112.html#status.line
fn is_valid_status_text(status_text: &[u8]) -> bool {
    // A status text is valid if it is either the empty string or matches the reason-phrase token production.
    // reason-phrase  = 1*( HTAB / SP / VCHAR / obs-text )
    // VCHAR          = %x21-7E
    // obs-text       = %x80-FF
    status_text
        .iter()
        .all(|&byte| byte == b'\t' || byte == b' ' || (0x21..=0x7E).contains(&byte) || byte >= 0x80)
}

// https://fetch.spec.whatwg.org/#response-class
#[derive(Trace)]
pub(crate) struct Response {
    // https://fetch.spec.whatwg.org/#concept-response-response
    // A Response object has an associated response (a response).
    response: CppResponseView,

    // https://fetch.spec.whatwg.org/#response-headers
    // A Response object also has an associated headers (null or a Headers object), initially null.
    headers: Ref<Headers>,
}

impl Wrappable for Response {}

impl Response {
    // https://fetch.spec.whatwg.org/#response-create
    pub(crate) fn create(vm: &Vm, response: CppResponseView, guard: Guard) -> Ref<Self> {
        // 1. Let responseObject be a new Response object with realm.
        // 2. Set responseObject’s response to response.
        // 3. Set responseObject’s headers to a new Headers object with realm, whose headers list is response’s headers
        //    list and guard is guard.
        // 4. Return responseObject.
        let headers = Headers::create(vm, HeadersHeaderList::Cpp(response.header_list()), guard);
        allocate(vm, |_| Self { response, headers })
    }

    // https://fetch.spec.whatwg.org/#initialize-a-response
    // NB: This initializes a new response before the Response object holding it is created, so the object's response
    //     is complete from the start. Nothing can observe the order.
    fn initialize(vm: &Vm, init: ResponseInit, body: Option<BodyWithType>) -> WebIdlResult<Self> {
        let headers = Headers::create(vm, HeadersHeaderList::Cpp(CppHeaderList::create()), Guard::Response);
        let header_list = headers.header_list();

        // 1. If init["status"] is not in the range 200 to 599, inclusive, then throw a RangeError.
        if !(200..=599).contains(&init.status) {
            return Err(Exception::range_error("Status must be in range 200-599"));
        }

        // 2. If init["statusText"] is not the empty string and does not match the reason-phrase token production,
        //    then throw a TypeError.
        let status_text = init.status_text.as_bytes();
        if !is_valid_status_text(status_text) {
            return Err(Exception::type_error(
                "Invalid statusText: does not match the reason-phrase token production",
            ));
        }

        // 3. Set response’s response’s status to init["status"].
        // 4. Set response’s response’s status message to init["statusText"].
        // NB: The status message holds the UTF-8 encoding of the code points of the statusText, which the statusText
        //     getter decodes again.
        let status_message = String::from_iter(status_text.iter().map(|&byte| char::from(byte)));

        // 5. If init["headers"] exists, then fill response’s headers with init["headers"].
        if let Some(init_headers) = init.headers {
            headers.fill(init_headers)?;
        }

        // 6. If body was given, then:
        let body = match body {
            Some(body) => {
                // 1. If response’s status is a null body status, then throw a TypeError.
                if is_null_body_status(init.status) {
                    return Err(Exception::type_error(
                        "Response with null body status cannot have a body",
                    ));
                }

                // 2. Set response’s body to body’s body.
                // NB: The response is created with the body below.

                // 3. If body’s type is non-null and response’s header list does not contain `Content-Type`, then
                //    append (`Content-Type`, body’s type) to response’s header list.
                if let Some(r#type) = &body.r#type
                    && !header_list.contains(b"Content-Type")
                {
                    header_list.append(b"Content-Type", &isomorphic_encode(r#type));
                }
                Some(body.body)
            }
            None => None,
        };

        let HeadersHeaderList::Cpp(header_list) = header_list else {
            unreachable!("the header list of a new response is one that LibHTTP holds");
        };
        let response =
            CppResponseView::create_for_init(init.status, status_message.as_bytes(), header_list, body.as_ref());
        Ok(Self { response, headers })
    }

    /// https://fetch.spec.whatwg.org/#concept-response-response
    pub(crate) fn response(&self) -> &CppResponseView {
        &self.response
    }

    // https://fetch.spec.whatwg.org/#dom-response
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        body: Option<BodyInit>,
        init: ResponseInit,
    ) -> WebIdlResult<Self> {
        // 1. Set this’s response to a new response.
        // 2. Set this’s headers to a new Headers object with this’s relevant realm, whose header list is this’s
        //    response’s header list and guard is "response".
        // 3. Let bodyWithType be null.
        // 4. If body is non-null, then set bodyWithType to the result of extracting body.
        let body_with_type = match &body {
            Some(body) => Some(extract_body(cx.realm(), body, false)?),
            None => None,
        };

        // 5. Perform initialize a response given this, init, and bodyWithType.
        Self::initialize(cx.vm(), init, body_with_type)
    }

    // https://fetch.spec.whatwg.org/#dom-response-error
    pub(crate) fn error(cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // The static error() method steps are to return the result of creating a Response object, given a new network
        // error, "immutable", and the current realm.
        Ok(Self::create(cx.vm(), CppResponseView::create_error(), Guard::Immutable))
    }

    // https://fetch.spec.whatwg.org/#dom-response-redirect
    pub(crate) fn redirect(cx: &BrandedCallContext<'_>, url: UsvString, status: u16) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();

        // 1. Let parsedURL be the result of parsing url with current settings object’s API base URL.
        // 2. If parsedURL is failure, then throw a TypeError.
        let Some(parsed_url) = current_settings_object(vm).parse_url(url.as_utf16_string()) else {
            return Err(Exception::type_error("Redirect URL is not valid"));
        };

        // 3. If status is not a redirect status, then throw a RangeError.
        if !is_redirect_status(status) {
            return Err(Exception::range_error(
                "Status must be one of 301, 302, 303, 307, or 308",
            ));
        }

        // NB: Step 4 runs after steps 5 to 7, so the Response object's response is complete when it is created.
        //     Nothing can observe the order.
        // 5. Set responseObject’s response’s status to status.
        // 6. Let value be parsedURL, serialized and isomorphic encoded.
        // 7. Append (`Location`, value) to responseObject’s response’s header list.
        let value = parsed_url.serialize(ExcludeFragment::No);
        let response = CppResponseView::create_redirect(status, value.as_bytes());

        // 4. Let responseObject be the result of creating a Response object, given a new response, "immutable", and
        //    the current realm.
        // 8. Return responseObject.
        Ok(Self::create(vm, response, Guard::Immutable))
    }

    // https://fetch.spec.whatwg.org/#dom-response-json
    pub(crate) fn json_response<'w>(
        cx: &mut BrandedCallContext<'w>,
        data: world::Value<'w>,
        init: ResponseInit,
    ) -> WebIdlResult<Ref<Self>> {
        let vm = cx.vm();

        // 1. Let bytes the result of running serialize a JavaScript value to JSON bytes on data.
        // 2. Let body be the result of extracting bytes.
        let body = extract_json_body(vm, cx.realm(), data.raw())?;

        // 3. Let responseObject be the result of creating a Response object, given a new response, "response", and
        //    the current realm.
        // 4. Perform initialize a response given responseObject, init, and (body, "application/json").
        let response_object = Self::initialize(
            vm,
            init,
            Some(BodyWithType {
                body,
                r#type: Some(Utf16String::from_ascii(b"application/json")),
            }),
        )?;

        // 5. Return responseObject.
        Ok(allocate(vm, |_| response_object))
    }

    // https://fetch.spec.whatwg.org/#concept-body-body
    fn associated_body(&self) -> Option<CppBody> {
        // Objects including the Body interface mixin have an associated body (null or a body).
        // A Response object’s body is its response’s body.
        self.response.body()
    }

    // https://fetch.spec.whatwg.org/#dom-response-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<ResponseType> {
        // The type getter steps are to return this’s response’s type.
        Ok(ResponseType::from_index(self.response.response_type()))
    }

    // https://fetch.spec.whatwg.org/#dom-response-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The url getter steps are to return the empty string if this’s response’s URL is null; otherwise this’s
        // response’s URL, serialized with exclude fragment set to true.
        Ok(self
            .response
            .url(true)
            .map_or_else(|| UsvString::from_ascii(b""), UsvString::from_ascii_string))
    }

    // https://fetch.spec.whatwg.org/#dom-response-redirected
    pub(crate) fn redirected(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The redirected getter steps are to return true if this’s response’s URL list has more than one item;
        // otherwise false.
        Ok(self.response.redirected())
    }

    // https://fetch.spec.whatwg.org/#dom-response-status
    pub(crate) fn status(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // The status getter steps are to return this’s response’s status.
        Ok(self.response.status())
    }

    // https://fetch.spec.whatwg.org/#dom-response-ok
    pub(crate) fn ok(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The ok getter steps are to return true if this’s response’s status is an ok status; otherwise false.
        Ok(is_ok_status(self.response.status()))
    }

    // https://fetch.spec.whatwg.org/#dom-response-statustext
    pub(crate) fn status_text(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        // The statusText getter steps are to return this’s response’s status message.
        let status_message = self.response.status_message();
        Ok(Utf16String::from_utf8(&String::from_utf8_lossy(&status_message)))
    }

    // https://fetch.spec.whatwg.org/#dom-response-headers
    pub(crate) fn headers(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Headers>> {
        // The headers getter steps are to return this’s headers.
        Ok(self.headers)
    }

    // https://fetch.spec.whatwg.org/#dom-response-clone
    pub(crate) fn clone(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<Self>> {
        // 1. If this is unusable, then throw a TypeError.
        if body::is_unusable(self.associated_body().as_ref()) {
            return Err(Exception::type_error("Response is unusable"));
        }

        // 2. Let clonedResponse be the result of cloning this’s response.
        let cloned_response = self.response.clone_response(cx.realm());

        // 3. Return the result of creating a Response object, given clonedResponse, this’s headers’s guard, and this’s
        //    relevant realm.
        Ok(Self::create(cx.vm(), cloned_response, self.headers.guard()))
    }

    // https://fetch.spec.whatwg.org/#dom-body-body
    pub(crate) fn body(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<ReadableStream>>> {
        Ok(body::body(self.associated_body().as_ref()))
    }

    // https://fetch.spec.whatwg.org/#dom-body-bodyused
    pub(crate) fn body_used(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(body::body_used(self.associated_body().as_ref()))
    }

    pub(crate) fn consume_body(&self, vm: &Vm, promise: StoredPromise, r#type: ConsumeBodyType) -> WebIdlResult<()> {
        body::consume_body(
            vm,
            promise,
            self.associated_body().as_ref(),
            r#type,
            None,
            Some(&self.response),
        );
        Ok(())
    }

    // https://fetch.spec.whatwg.org/#dom-body-arraybuffer
    pub(crate) fn array_buffer(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::ArrayBuffer)
    }

    // https://fetch.spec.whatwg.org/#dom-body-blob
    pub(crate) fn blob(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Blob)
    }

    // https://fetch.spec.whatwg.org/#dom-body-bytes
    pub(crate) fn bytes(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Bytes)
    }

    // https://fetch.spec.whatwg.org/#dom-body-formdata
    pub(crate) fn form_data(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::FormData)
    }

    // https://fetch.spec.whatwg.org/#dom-body-json
    pub(crate) fn json(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Json)
    }

    // https://fetch.spec.whatwg.org/#dom-body-text
    pub(crate) fn text(&self, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        self.consume_body(cx.vm(), promise, ConsumeBodyType::Text)
    }

    // https://fetch.spec.whatwg.org/#dom-body-textstream
    pub(crate) fn text_stream(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ReadableStream>> {
        body::text_stream(cx, self.associated_body().as_ref())
    }
}

/// A new Response object whose response is the response and whose headers have the guard,
/// https://fetch.spec.whatwg.org/#response-create
///
/// # Safety
///
/// `response` must be a live response.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_fetch_response_create(response: *mut c_void, guard: u8) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live response.
    let response = unsafe { CppResponseView::from_raw(response) };
    cell_into_abi(Response::create(vm, response, Guard::from_abi(guard)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_fetch_response_response(response: &InterfaceCell) -> *mut c_void {
    response.implementation::<Response>().response.as_ptr()
}
