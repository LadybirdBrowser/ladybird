/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2022-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;
use std::borrow::Cow;

use ak::Utf16String;
use encoding_rs::UTF_8;
use libjs_rust::api::{Gc, Realm, Vm};

use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{InterfaceCell, Ref, allocate, with_temporary_execution_context_and_callbacks};
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::domurl::url_search_params::URLSearchParams;
use crate::fetch::infrastructure::http::bodies::{BodySource, CppBody};
use crate::file_api::blob::AnyBlob;
use crate::html::form_submission::multipart_form_data_encode;
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm};
use crate::streams::readable_byte_stream_controller::readable_byte_stream_controller_enqueue_native_bytes;
use crate::streams::readable_stream::{ReadableStream, ReadableStreamState, is_readable_stream_locked};
use crate::streams::underlying_source::ReadableStreamController;
use crate::xhr::form_data::FormData;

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

/// Steps 1 to 4 of extracting an object that is neither a ReadableStream nor a Blob, in the realm,
/// https://fetch.spec.whatwg.org/#concept-bodyinit-extract
pub(crate) fn new_stream_with_byte_reading_support(vm: &Vm, realm: Gc<Realm>) -> Ref<ReadableStream> {
    // 4. Otherwise, set stream to a new ReadableStream object, and set up stream with byte reading support.
    let stream = allocate(vm, |_| ReadableStream::new(realm));
    with_call_context(vm, realm, |cx| {
        ReadableStream::set_up_with_byte_reading_support(
            stream,
            cx,
            PullAlgorithm::WithByteReadingSupport(None),
            CancelAlgorithm::ReturnsResolvedUndefined,
            0.0,
        );
    });
    stream
}

/// What extracting takes: a BodyInit or a byte sequence.
enum Extractable<'a> {
    ReadableStream(Ref<ReadableStream>),
    Blob(&'a AnyBlob),
    BufferSource(&'a BufferSource),
    ByteSequence(&'a [u8]),
    FormData(Ref<FormData>),
    URLSearchParams(Ref<URLSearchParams>),
    String(&'a UsvString),
}

impl<'a> From<&'a BodyInit> for Extractable<'a> {
    fn from(object: &'a BodyInit) -> Self {
        match object {
            BodyInit::ReadableStream(stream) => Self::ReadableStream(*stream),
            BodyInit::Blob(blob) => Self::Blob(blob),
            BodyInit::BufferSource(buffer_source) => Self::BufferSource(buffer_source),
            BodyInit::FormData(form_data) => Self::FormData(*form_data),
            BodyInit::URLSearchParams(url_search_params) => Self::URLSearchParams(*url_search_params),
            BodyInit::USVString(string) => Self::String(string),
        }
    }
}

impl<'a> From<&'a XMLHttpRequestBodyInit> for Extractable<'a> {
    fn from(object: &'a XMLHttpRequestBodyInit) -> Self {
        match object {
            XMLHttpRequestBodyInit::Blob(blob) => Self::Blob(blob),
            XMLHttpRequestBodyInit::Bytes(bytes) => Self::ByteSequence(bytes),
            XMLHttpRequestBodyInit::FormData(form_data) => Self::FormData(*form_data),
            XMLHttpRequestBodyInit::URLSearchParams(url_search_params) => Self::URLSearchParams(*url_search_params),
            XMLHttpRequestBodyInit::String(string) => Self::String(string),
        }
    }
}

/// https://fetch.spec.whatwg.org/#bodyinit-safely-extract
pub(crate) fn safely_extract_body(realm: Gc<Realm>, object: &XMLHttpRequestBodyInit) -> WebIdlResult<BodyWithType> {
    // 1. If object is a ReadableStream object, then:
    //     1. Assert: object is neither disturbed nor locked.
    // NB: An XMLHttpRequestBodyInit is never a ReadableStream.

    // 2. Return the result of extracting object.
    // AD-HOC: Extracting a Blob that refers to a file that cannot be read, or a FormData that holds one, throws, though
    //         the spec has safely extracting never throw.
    extract(realm, object.into(), false)
}

/// https://fetch.spec.whatwg.org/#concept-bodyinit-extract
pub(crate) fn extract_body(realm: Gc<Realm>, object: &BodyInit, keepalive: bool) -> WebIdlResult<BodyWithType> {
    extract(realm, object.into(), keepalive)
}

/// https://fetch.spec.whatwg.org/#byte-sequence-as-a-body
/// The body of the result of safely extracting the bytes that C++ lends for the call into the stream, which LibWeb
/// takes over.
#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_byte_sequence_as_body(stream: &InterfaceCell, bytes: ak::Span<'_, u8>) -> *mut c_void {
    extract_into_stream(stream.object(), Extractable::ByteSequence(bytes.as_slice()), false)
        .must()
        .body
        .as_ptr()
}

/// https://fetch.spec.whatwg.org/#concept-bodyinit-extract
fn extract(realm: Gc<Realm>, object: Extractable<'_>, keepalive: bool) -> WebIdlResult<BodyWithType> {
    // AD-HOC: LibFetch sends a body from its source's bytes, so a Blob that refers to a file the user chose is read
    //         here, and its body is that of the bytes, with the Blob's type. Extracting it throws if the file cannot be
    //         read, where the spec would error the body's stream as it is read.
    if let Extractable::Blob(blob) = &object
        && blob.bytes_in_memory().is_none()
    {
        let bytes = blob.read_bytes(realm)?.into_vec();
        let stream = new_stream_with_byte_reading_support(Vm::of_this_thread(), realm);
        let mut body_with_type = extract_into_stream(stream, Extractable::ByteSequence(&bytes), keepalive)?;
        body_with_type.r#type = (!blob.type_string().is_empty()).then(|| blob.type_string().clone());
        return Ok(body_with_type);
    }

    // 1. Let stream be null.
    // 2. If object is a ReadableStream object, then set stream to object.
    // 3. Otherwise, if object is a Blob object, set stream to the result of running object’s get stream.
    // 4. Otherwise, set stream to a new ReadableStream object, and set up stream with byte reading support.
    let stream = match &object {
        Extractable::ReadableStream(stream) => *stream,
        Extractable::Blob(blob) => blob.get_stream(realm),
        _ => new_stream_with_byte_reading_support(Vm::of_this_thread(), realm),
    };

    extract_into_stream(stream, object, keepalive)
}

/// Steps 5 to 14 of extracting the object, given the stream of steps 1 to 4.
/// https://fetch.spec.whatwg.org/#concept-bodyinit-extract
fn extract_into_stream(
    stream: Ref<ReadableStream>,
    object: Extractable<'_>,
    keepalive: bool,
) -> WebIdlResult<BodyWithType> {
    with_temporary_execution_context_and_callbacks(stream.realm(), || {
        let vm = Vm::of_this_thread();

        // 5. Assert: stream is a ReadableStream object.

        // 6. Let action be null.
        // NB: The action that LibWeb runs is the one that returns a byte sequence source, see step 11.

        // 7. Let source be null.
        let source: Option<BodySource<'_>>;

        // 8. Let length be null.
        let mut length: Option<u64> = None;

        // 9. Let type be null.
        let mut r#type: Option<Utf16String> = None;

        // 10. Switch on object.
        match object {
            // Blob
            Extractable::Blob(blob) => {
                // Set source to object.
                source = Some(BodySource::Blob(blob));

                // Set length to object’s size.
                length = Some(blob.size_in_bytes());

                // If object’s type attribute is not the empty byte sequence, set type to its value.
                if !blob.type_string().is_empty() {
                    r#type = Some(blob.type_string().clone());
                }
            }
            // byte sequence
            Extractable::ByteSequence(bytes) => {
                // Set source to object.
                source = Some(BodySource::ByteSequence(Cow::Borrowed(bytes)));
            }
            // BufferSource
            Extractable::BufferSource(buffer_source) => {
                // Set source to a copy of the bytes held by object.
                let mut bytes = Vec::new();
                // SAFETY: Copying the bytes neither runs script nor allocates a cell.
                unsafe { buffer_source.with_bytes(|held| bytes.extend_from_slice(held)) };
                source = Some(BodySource::ByteSequence(Cow::Owned(bytes)));
            }
            // FormData
            Extractable::FormData(form_data) => {
                // Set action to this step: run the multipart/form-data encoding algorithm, with object’s entry list
                // and UTF-8.
                // AD-HOC: The spec does not say what happens when a file in the entry list cannot be read, which one
                //         that the user chose can fail to be. Extracting the body throws then, as LibFetch sends a body
                //         from its source's bytes.
                let settings_object = settings_object_of_realm(vm, stream.realm());
                let (bytes, boundary) = multipart_form_data_encode(&form_data.entry_list(), UTF_8, &settings_object)?;

                // Set source to object.
                // NB: LibWeb runs the action here, and holds the source as the bytes that it gives.
                source = Some(BodySource::ByteSequence(Cow::Owned(bytes)));

                // FIXME: Set length to unclear, see html/6424 for improving this.

                // Set type to `multipart/form-data; boundary=`, followed by the multipart/form-data boundary string
                // generated by the multipart/form-data encoding algorithm.
                r#type = Some(Utf16String::from_utf8(&format!(
                    "multipart/form-data; boundary={boundary}"
                )));
            }
            // URLSearchParams
            Extractable::URLSearchParams(url_search_params) => {
                // Set source to the result of running the application/x-www-form-urlencoded serializer with object’s
                // list.
                source = Some(BodySource::ByteSequence(Cow::Owned(
                    url_search_params.serialize().into_bytes(),
                )));

                // Set type to `application/x-www-form-urlencoded;charset=UTF-8`.
                r#type = Some(Utf16String::from_ascii(
                    b"application/x-www-form-urlencoded;charset=UTF-8",
                ));
            }
            // scalar value string
            Extractable::String(string) => {
                // Set source to the UTF-8 encoding of object.
                source = Some(BodySource::ByteSequence(Cow::Owned(
                    String::from_utf16_lossy(string.as_utf16_string().to_utf16().as_ref()).into_bytes(),
                )));

                // Set type to `text/plain;charset=UTF-8`.
                r#type = Some(Utf16String::from_ascii(b"text/plain;charset=UTF-8"));
            }
            // ReadableStream
            Extractable::ReadableStream(stream) => {
                // If keepalive is true, then throw a TypeError.
                if keepalive {
                    return Err(Exception::type_error(
                        "Cannot extract body from stream when keepalive is set",
                    ));
                }

                // If object is disturbed or locked, then throw a TypeError.
                if stream.disturbed() || is_readable_stream_locked(stream) {
                    return Err(Exception::type_error(
                        "Cannot extract body from disturbed or locked stream",
                    ));
                }

                source = None;
            }
        }

        // 11. If source is a byte sequence, then set action to a step that returns source and length to source’s
        //     length.
        let action = match &source {
            Some(BodySource::ByteSequence(bytes)) => {
                length = Some(bytes.len() as u64);
                Some(bytes)
            }
            _ => None,
        };

        // 12. If action is non-null, then run these steps in parallel:
        if let Some(bytes) = action {
            // AD-HOC: There is a race condition between document population (Ex: load_html_document->fully_read->
            //         read_all_bytes->readable_stream_default_reader_read) and stream population. So currently we run
            //         stream population synchronously.

            // 1. Run action.
            // Whenever one or more bytes are available and stream is not errored, enqueue the result of creating a
            // Uint8Array from the available bytes into stream.
            if !bytes.is_empty() && stream.state() != ReadableStreamState::Errored {
                let Some(ReadableStreamController::ReadableByteStreamController(controller)) = stream.controller()
                else {
                    unreachable!("a stream set up with byte reading support has a ReadableByteStreamController");
                };
                stream
                    .with_context(vm, |cx| {
                        readable_byte_stream_controller_enqueue_native_bytes(cx, controller, bytes)
                    })
                    .must();
            }

            // When running action is done, close stream.
            ReadableStream::close(stream, vm);
        }

        // 13. Let body be a body whose stream is stream, source is source, and length is length.
        let body = CppBody::create(stream, source.as_ref(), length);

        // 14. Return (body, type).
        Ok(BodyWithType { body, r#type })
    })
}
