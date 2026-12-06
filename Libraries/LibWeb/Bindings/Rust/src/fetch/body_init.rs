/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, Object, Realm, Vm};

use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, cell_into_abi};
use crate::bindings::{Exception, WebIdlResult};
use crate::domurl::url_search_params::URLSearchParams;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::file_api::blob::AnyBlob;
use crate::streams::readable_stream::{ReadableStream, is_readable_stream_locked};
use crate::xhr::form_data::FormData;

#[repr(u8)]
enum BodyInitKind {
    Blob = 0,
    Bytes = 1,
    FormData = 2,
    URLSearchParams = 3,
    String = 4,
    ReadableStream = 5,
    BufferSource = 6,
}

/// Web::Fetch::BodyInitABI.
#[repr(C)]
pub(crate) struct BodyInitAbi<'a> {
    kind: BodyInitKind,
    cell: *mut c_void,
    bytes: ak::Span<'a, u8>,
    string: usize,
}

unsafe extern "C" {
    fn web_fetch_safely_extract_body(
        settings_object: *mut c_void,
        object: *const BodyInitAbi<'_>,
        out_type: *mut usize,
    ) -> *mut c_void;
}

/// https://fetch.spec.whatwg.org/#typedefdef-xmlhttprequestbodyinit
pub(crate) enum XMLHttpRequestBodyInit {
    Blob(AnyBlob),
    Bytes(Vec<u8>),
    FormData(Ref<FormData>),
    URLSearchParams(Ref<URLSearchParams>),
    String(UsvString),
}

/// https://fetch.spec.whatwg.org/#bodyinit
#[derive(Clone)]
pub(crate) enum BodyInit {
    ReadableStream(Ref<ReadableStream>),
    Blob(AnyBlob),
    BufferSource(BufferSource),
    FormData(Ref<FormData>),
    URLSearchParams(Ref<URLSearchParams>),
    USVString(UsvString),
}

/// https://fetch.spec.whatwg.org/#body-with-type
pub(crate) struct BodyWithType {
    pub(crate) body: CppBody,
    pub(crate) r#type: Option<Utf16String>,
}

/// https://fetch.spec.whatwg.org/#bodyinit-safely-extract
pub(crate) fn safely_extract_body(realm: Gc<Realm>, object: &XMLHttpRequestBodyInit) -> BodyWithType {
    let mut abi = empty_abi();
    match object {
        XMLHttpRequestBodyInit::Blob(blob) => {
            abi.kind = BodyInitKind::Blob;
            abi.cell = blob.clone().cell_into_abi();
        }
        XMLHttpRequestBodyInit::Bytes(bytes) => abi.bytes = ak::Span::new(bytes),
        XMLHttpRequestBodyInit::FormData(form_data) => {
            abi.kind = BodyInitKind::FormData;
            abi.cell = cell_into_abi(*form_data);
        }
        XMLHttpRequestBodyInit::URLSearchParams(url_search_params) => {
            abi.kind = BodyInitKind::URLSearchParams;
            abi.cell = cell_into_abi(*url_search_params);
        }
        XMLHttpRequestBodyInit::String(string) => {
            abi.kind = BodyInitKind::String;
            abi.string = string.as_utf16_string().raw_identity();
        }
    }
    extract_abi(realm, &abi)
}

fn empty_abi() -> BodyInitAbi<'static> {
    BodyInitAbi {
        kind: BodyInitKind::Bytes,
        cell: core::ptr::null_mut(),
        bytes: ak::Span::new(&[]),
        string: 0,
    }
}

/// https://fetch.spec.whatwg.org/#concept-bodyinit-extract
pub(crate) fn extract_body(realm: Gc<Realm>, object: &BodyInit, keepalive: bool) -> WebIdlResult<BodyWithType> {
    if let BodyInit::ReadableStream(stream) = object {
        // NB: These are the steps of extracting a ReadableStream that can throw, which run before LibWeb extracts
        //     it. Nothing can observe that they run first.
        // If keepalive is true, then throw a TypeError.
        if keepalive {
            return Err(Exception::type_error(
                "Cannot extract body from stream when keepalive is set",
            ));
        }

        // If object is disturbed or locked, then throw a TypeError.
        if stream.disturbed() || is_readable_stream_locked(*stream) {
            return Err(Exception::type_error(
                "Cannot extract body from disturbed or locked stream",
            ));
        }
    }
    Ok(extract_abi(realm, &body_init_to_abi(object)))
}

/// The object as LibWeb's C++ code takes it, which it lends for as long as the object lives.
pub(crate) fn body_init_to_abi(object: &BodyInit) -> BodyInitAbi<'_> {
    let mut abi = empty_abi();
    match object {
        BodyInit::ReadableStream(stream) => {
            abi.kind = BodyInitKind::ReadableStream;
            abi.cell = cell_into_abi(*stream);
        }
        BodyInit::Blob(blob) => {
            abi.kind = BodyInitKind::Blob;
            abi.cell = blob.clone().cell_into_abi();
        }
        BodyInit::BufferSource(buffer_source) => {
            abi.kind = BodyInitKind::BufferSource;
            abi.cell = match buffer_source {
                BufferSource::ArrayBuffer(buffer) => buffer.upcast::<Object>().as_ptr().cast(),
                BufferSource::DataView(view) => view.upcast::<Object>().as_ptr().cast(),
                BufferSource::TypedArray(typed_array) => typed_array.upcast::<Object>().as_ptr().cast(),
            };
        }
        BodyInit::FormData(form_data) => {
            abi.kind = BodyInitKind::FormData;
            abi.cell = cell_into_abi(*form_data);
        }
        BodyInit::URLSearchParams(url_search_params) => {
            abi.kind = BodyInitKind::URLSearchParams;
            abi.cell = cell_into_abi(*url_search_params);
        }
        BodyInit::USVString(string) => {
            abi.kind = BodyInitKind::String;
            abi.string = string.as_utf16_string().raw_identity();
        }
    }
    abi
}

fn extract_abi(realm: Gc<Realm>, abi: &BodyInitAbi<'_>) -> BodyWithType {
    let mut r#type = 0;
    // SAFETY: The settings object and the object are live, the object is lent for the call, and LibWeb returns a live
    //         body and hands over 0 or the type.
    unsafe {
        let body = CppBody::from_raw(web_fetch_safely_extract_body(
            settings_object_of_realm(Vm::of_this_thread(), realm).as_ptr(),
            abi,
            &raw mut r#type,
        ));
        BodyWithType {
            body,
            r#type: (r#type != 0).then(|| Utf16String::from_raw_owned(r#type)),
        }
    }
}
