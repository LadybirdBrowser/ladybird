/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Body interface mixin, https://fetch.spec.whatwg.org/#body-mixin, whose members Request and Response run on
//! their body.

use core::ffi::c_void;

use crate::bindings::interface::Ref;
use crate::bindings::promise::WebIdlPromise;
use crate::bindings::{CallContext, Exception, MustNotThrow, WebIdlResult};
use crate::encoding::text_decoder_stream::TextDecoderStream;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::CppRequest;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm, StartAlgorithm};
use crate::streams::readable_stream::{
    ReadableStream, create_readable_stream, is_readable_stream_locked, readable_stream_close,
};

unsafe extern "C" {
    fn web_fetch_consume_body(
        promise: *mut c_void,
        body: *mut c_void,
        r#type: u8,
        request: *mut c_void,
        response: *mut c_void,
    );
}

/// What consuming a body converts its bytes to, which a member of the mixin picks.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum ConsumeBodyType {
    ArrayBuffer,
    Blob,
    Bytes,
    FormData,
    Json,
    Text,
}

// https://fetch.spec.whatwg.org/#body-unusable
pub(crate) fn is_unusable(body: Option<&CppBody>) -> bool {
    // An object including the Body interface mixin is said to be unusable if its body is non-null and its body’s
    // stream is disturbed or locked.
    body.is_some_and(|body| {
        let stream = body.stream();
        stream.disturbed() || is_readable_stream_locked(stream)
    })
}

// https://fetch.spec.whatwg.org/#dom-body-body
pub(crate) fn body(body: Option<&CppBody>) -> Option<Ref<ReadableStream>> {
    // The body getter steps are to return null if this’s body is null; otherwise this’s body’s stream.
    body.map(CppBody::stream)
}

// https://fetch.spec.whatwg.org/#dom-body-bodyused
pub(crate) fn body_used(body: Option<&CppBody>) -> bool {
    // The bodyUsed getter steps are to return true if this’s body is non-null and this’s body’s stream is disturbed;
    // otherwise false.
    body.is_some_and(|body| body.stream().disturbed())
}

/// https://fetch.spec.whatwg.org/#concept-body-consume-body, with the conversion of the member that runs it. The
/// request or the response is that of the object, whose header list gives its MIME type.
pub(crate) fn consume_body(
    promise: WebIdlPromise,
    body: Option<&CppBody>,
    r#type: ConsumeBodyType,
    request: Option<&CppRequest>,
    response: Option<&CppResponseView>,
) {
    // SAFETY: The promise, the body, the request and the response are live.
    unsafe {
        web_fetch_consume_body(
            promise.as_ptr().cast(),
            body.map_or(core::ptr::null_mut(), CppBody::as_ptr),
            r#type as u8,
            request.map_or(core::ptr::null_mut(), CppRequest::as_ptr),
            response.map_or(core::ptr::null_mut(), CppResponseView::as_ptr),
        );
    }
}

/// https://fetch.spec.whatwg.org/#dom-body-textstream
pub(crate) fn text_stream(cx: &CallContext, body: Option<&CppBody>) -> WebIdlResult<Ref<ReadableStream>> {
    let vm = cx.vm();

    // 1. If this is unusable, then throw a TypeError.
    if is_unusable(body) {
        return Err(Exception::type_error("Body is unusable"));
    }

    // 2. If this's body is null:
    let Some(body) = body else {
        // 1. Let emptyStream be a new ReadableStream in this's relevant realm.
        // 2. Set up emptyStream.
        let empty_stream = create_readable_stream(
            cx,
            StartAlgorithm::ReturnsUndefined,
            PullAlgorithm::ReturnsResolvedUndefined,
            CancelAlgorithm::ReturnsResolvedUndefined,
            None,
            None,
        )
        .must();

        // 3. Close emptyStream.
        readable_stream_close(vm, empty_stream);

        // 4. Return emptyStream.
        return Ok(empty_stream);
    };

    // 3. Let stream be this's body's stream.
    let stream = body.stream();

    // 4. Let decoder be a new TextDecoderStream object in this's relevant realm.
    // 5. Set up decoder with UTF-8.
    let decoder = TextDecoderStream::set_up(cx, encoding_rs::UTF_8, false, false);

    // 6. Return the result of stream, piped through decoder.
    Ok(ReadableStream::piped_through(
        stream,
        vm,
        decoder.transform(),
        false,
        false,
        false,
        None,
    ))
}
