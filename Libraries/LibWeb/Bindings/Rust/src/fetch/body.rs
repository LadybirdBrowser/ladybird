/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Body interface mixin, https://fetch.spec.whatwg.org/#body-mixin, whose members Request and Response run on
//! their body.

use core::cell::RefCell;
use std::rc::Rc;

use ak::Utf16String;
use encoding_rs::UTF_8;
use libhttp_rust::header_list::HeaderList;
use libhttp_rust::http::{is_header_name, is_http_tab_or_space};
use libjs_rust::api::{
    ArrayBuffer, ArrayBufferShared, EmbedderCell, EmbedderClass, EmbedderValue, Gc, JSONObject, MarkedVec, Object,
    PrimitiveString, Realm, Trace, TypedArrayBase, TypedArrayKind, Utf16View, Value, Visitor, Vm,
    create_typed_array_on_buffer,
};
use liburl_rust::url::form_urlencoded;
use libwebcommon_rust::fetch::mime::extract_mime_type;
use libwebcommon_rust::mime_sniff::mime_type::MimeType;

use crate::bindings::conversions::{BufferSource, UsvString};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{
    Ref, allocate, with_temporary_execution_context, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, exception_value, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::bindings::world::with_call_context;
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::encoding::text_decoder_stream::TextDecoderStream;
use crate::encoding::utf8;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::file_api::blob::Blob;
use crate::file_api::file::File;
use crate::streams::algorithms::{CancelAlgorithm, PullAlgorithm, StartAlgorithm};
use crate::streams::read_request::ReadRequest;
use crate::streams::readable_stream::{
    ReadableStream, create_readable_stream, is_readable_stream_locked, readable_stream_close,
};
use crate::streams::readable_stream_default_reader::{
    ReadAllBytesSteps, ReadableStreamDefaultReader, readable_stream_default_reader_read,
};
use crate::xhr::form_data::{Entry, FormData, FormDataEntryValue, file_property_bag};

/// What consuming a body converts its bytes to, which a member of the mixin picks.
#[derive(Clone, Copy)]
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
/// NB: The binding of the member creates the promise in the object's relevant realm.
pub(crate) fn consume_body(
    vm: &Vm,
    promise: StoredPromise,
    body: Option<&CppBody>,
    r#type: ConsumeBodyType,
    request_header_list: Option<&Rc<RefCell<HeaderList>>>,
    response: Option<&CppResponseView>,
) {
    let realm = promise.realm();

    // 1. If object is unusable, then return a promise rejected with a TypeError.
    if is_unusable(body) {
        promise.reject_with_exception(vm, Exception::type_error("Body is unusable"));
        return;
    }

    // 2. Let promise be a new promise.
    // 3. Let errorSteps given error be to reject promise with error.
    // 4. Let successSteps given a byte sequence data be to resolve promise with the result of running
    //    convertBytesToJSValue with data. If that threw an exception, then run errorSteps with that exception.
    let steps = ConsumeBodySteps {
        promise,
        r#type,
        request_header_list: request_header_list.cloned(),
        response: response.cloned(),
    };

    // 5. If object’s body is null, then run successSteps with an empty byte sequence.
    let Some(body) = body else {
        steps.success_steps(vm, Vec::new());
        return;
    };

    // 6. Otherwise, fully read object’s body given successSteps, errorSteps, and object’s relevant global object.
    fully_read(vm, realm, body, steps, realm);
}

/// The successSteps and the errorSteps of consuming a body, with what they capture.
#[derive(Trace)]
struct ConsumeBodySteps {
    promise: StoredPromise,
    #[gc(untraced)]
    r#type: ConsumeBodyType,
    #[gc(untraced)]
    request_header_list: Option<Rc<RefCell<HeaderList>>>,
    response: Option<CppResponseView>,
}

impl ConsumeBodySteps {
    // successSteps
    fn success_steps(&self, vm: &Vm, data: Vec<u8>) {
        let realm = self.promise.realm();
        // AD-HOC: An execution context is required for Promise's reject function and JSON.parse.
        with_temporary_execution_context(realm, || match self.convert_bytes_to_js_value(vm, realm, data) {
            Ok(value) => self.promise.resolve(vm, value),
            Err(exception) => self.promise.reject(vm, exception_value(vm, realm, exception)),
        });
    }

    // errorSteps
    fn error_steps(&self, vm: &Vm, error: Value) {
        // AD-HOC: An execution context is required for Promise's reject function.
        with_temporary_execution_context(self.promise.realm(), || self.promise.reject(vm, error));
    }

    /// convertBytesToJSValue, the algorithm of the member that takes a byte sequence and returns a JavaScript value or
    /// throws an exception.
    fn convert_bytes_to_js_value(&self, vm: &Vm, realm: Gc<Realm>, bytes: Vec<u8>) -> WebIdlResult<Value> {
        match self.r#type {
            // https://fetch.spec.whatwg.org/#dom-body-arraybuffer
            ConsumeBodyType::ArrayBuffer => {
                // The arrayBuffer() method steps are to return the result of running consume body with this and the
                // following step given a byte sequence bytes: return the result of creating an ArrayBuffer from bytes
                // in this’s relevant realm.
                // NOTE: The above method can reject with a RangeError.
                Ok(Value::from_object(ArrayBuffer::create_from_bytes(
                    vm,
                    realm,
                    &bytes,
                    ArrayBufferShared::No,
                )))
            }
            // https://fetch.spec.whatwg.org/#dom-body-blob
            ConsumeBodyType::Blob => {
                // The blob() method steps are to return the result of running consume body with this and the
                // following step given a byte sequence bytes: return a Blob whose contents are bytes and whose type
                // attribute is the result of get the MIME type with this.
                // NB: If extracting the MIME type returns failure, other browsers set it to an empty string.
                let mime_type = self.mime_type().map_or_else(
                    || Utf16String::from_utf8(""),
                    |mime_type| Utf16String::from_utf8(&mime_type.serialize()),
                );
                let blob = allocate(vm, |_| Blob::new(bytes, mime_type));
                Ok(Value::from_object(with_call_context(vm, realm, |cx| wrap(cx, blob))))
            }
            // https://fetch.spec.whatwg.org/#dom-body-bytes
            ConsumeBodyType::Bytes => {
                // The bytes() method steps are to return the result of running consume body with this and the
                // following step given a byte sequence bytes: return the result of creating a Uint8Array from bytes in
                // this’s relevant realm.
                // NOTE: The above method can reject with a RangeError.
                let length = bytes.len();
                let array_buffer = ArrayBuffer::create_from_bytes(vm, realm, &bytes, ArrayBufferShared::No);
                let typed_array =
                    create_typed_array_on_buffer(vm, realm, TypedArrayKind::Uint8Array, length, array_buffer);
                Ok(Value::from_object(typed_array.upcast::<Object>()))
            }
            // https://fetch.spec.whatwg.org/#dom-body-formdata
            ConsumeBodyType::FormData => {
                // The formData() method steps are to return the result of running consume body with this and the
                // following steps given a byte sequence bytes:
                // NB: form_data_from_bytes() runs these steps.
                let form_data = form_data_from_bytes(vm, self.mime_type(), &bytes)
                    .map_err(|message| Exception::type_error(&message))?;
                Ok(Value::from_object(with_call_context(vm, realm, |cx| {
                    wrap(cx, form_data)
                })))
            }
            // https://fetch.spec.whatwg.org/#dom-body-json
            ConsumeBodyType::Json => {
                // The json() method steps are to return the result of running consume body with this and parse JSON
                // from bytes.
                // NOTE: The above method can reject with a SyntaxError.
                // https://infra.spec.whatwg.org/#parse-json-bytes-to-a-javascript-value
                // 1. Let string be the result of running UTF-8 decode on bytes.
                let (string, _) = UTF_8.decode_with_bom_removal(&bytes);
                let string = Utf16String::from_utf8(&string);

                // 2. Return the result of parsing a JSON string to an Infra value given string.
                // https://infra.spec.whatwg.org/#parse-a-json-string-to-a-javascript-value
                // 1. Return ? Call(%JSON.parse%, undefined, « string »).
                Ok(JSONObject::parse_json(vm, Utf16View::of_string(&string), None)?)
            }
            // https://fetch.spec.whatwg.org/#dom-body-text
            ConsumeBodyType::Text => {
                // The text() method steps are to return the result of running consume body with this and UTF-8 decode.
                let text = utf8::decode_for_js(&bytes)?;
                Ok(Value::from_string(PrimitiveString::create(vm, text)))
            }
        }
    }

    // https://fetch.spec.whatwg.org/#concept-body-mime-type
    fn mime_type(&self) -> Option<MimeType> {
        // Objects including the Body interface mixin need to define an associated MIME type algorithm which takes no
        // arguments and returns failure or a MIME type.
        // A Request object’s MIME type is to return the result of extracting a MIME type from its request’s header
        // list.
        if let Some(request_header_list) = &self.request_header_list {
            return extract_mime_type(&*request_header_list.borrow());
        }
        // A Response object’s MIME type is to return the result of extracting a MIME type from its response’s header
        // list.
        self.response
            .as_ref()
            .expect("the object is a Request or a Response")
            .extract_mime_type()
    }
}

impl ProcessBody for ConsumeBodySteps {
    fn process_body(&self, vm: &Vm, bytes: Vec<u8>) {
        self.success_steps(vm, bytes);
    }

    fn process_body_error(&self, vm: &Vm, error: Value) {
        self.error_steps(vm, error);
    }
}

/// The processBody and the processBodyError of https://fetch.spec.whatwg.org/#body-fully-read
pub(crate) trait ProcessBody: Trace + 'static {
    fn process_body(&self, vm: &Vm, bytes: Vec<u8>);
    fn process_body_error(&self, vm: &Vm, error: Value);
}

struct ProcessBodyCell(Box<dyn ProcessBody>);

// SAFETY: The algorithms are all this holds.
unsafe impl Trace for ProcessBodyCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }
}

static PROCESS_BODY_CLASS: EmbedderClass<ProcessBodyCell> = EmbedderClass::new("FetchProcessBody");

impl EmbedderValue for ProcessBodyCell {
    const CLASS: &'static EmbedderClass<Self> = &PROCESS_BODY_CLASS;
}

/// The successSteps and the errorSteps of fully reading a body, which queue fetch tasks to process it.
#[derive(Trace)]
pub(crate) struct FullyReadSteps {
    steps: Gc<EmbedderCell<ProcessBodyCell>>,
    /// The realm of the global object that is taskDestination.
    task_destination_realm: Gc<Realm>,
}

/// The bytes a fetch task gives processBody, which the task captures without copying them.
#[derive(Clone, Trace)]
struct ProcessBodyBytes {
    #[gc(untraced)]
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl FullyReadSteps {
    // 2. Let successSteps given a byte sequence bytes be to queue a fetch task to run processBody given bytes, with
    //    taskDestination.
    pub(crate) fn success_steps(&self, vm: &Vm, bytes: Vec<u8>) {
        let bytes = ProcessBodyBytes {
            bytes: Rc::new(RefCell::new(bytes)),
        };
        queue_a_fetch_task(
            vm,
            self.task_destination_realm.global_object(),
            (self.steps, bytes),
            |vm, (steps, bytes)| {
                steps
                    .0
                    .process_body(vm, core::mem::take(&mut *bytes.bytes.borrow_mut()));
            },
        );
    }

    // 3. Let errorSteps optionally given an exception exception be to queue a fetch task to run processBodyError given
    //    exception, with taskDestination.
    pub(crate) fn failure_steps(&self, vm: &Vm, error: Value) {
        queue_a_fetch_task(
            vm,
            self.task_destination_realm.global_object(),
            (self.steps, error),
            |vm, (steps, error)| {
                steps.0.process_body_error(vm, error);
            },
        );
    }
}

// https://fetch.spec.whatwg.org/#queue-a-fetch-task
fn queue_a_fetch_task<C: Trace + Clone + 'static>(
    vm: &Vm,
    task_destination: Gc<Object>,
    captures: C,
    steps: fn(&Vm, C),
) {
    // 1. If taskDestination is a parallel queue, then enqueue algorithm to taskDestination.
    // NB: Consuming a body gives a global object.
    // 2. Otherwise, queue a global task on the networking task source with taskDestination and algorithm.
    queue_a_global_task(vm, task_destination, TaskSource::Networking, captures, steps);
}

/// https://fetch.spec.whatwg.org/#body-fully-read
pub(crate) fn fully_read(
    vm: &Vm,
    realm: Gc<Realm>,
    body: &CppBody,
    steps: impl ProcessBody,
    task_destination_realm: Gc<Realm>,
) {
    with_temporary_execution_context_and_callbacks(realm, || {
        // 1. If taskDestination is null, then set taskDestination to the result of starting a new parallel queue.
        // NB: Every caller gives a global object.
        // 2. Let successSteps given a byte sequence bytes be to queue a fetch task to run processBody given bytes,
        //    with taskDestination.
        // 3. Let errorSteps optionally given an exception exception be to queue a fetch task to run processBodyError
        //    given exception, with taskDestination.
        let read_all_bytes_steps = FullyReadSteps {
            steps: PROCESS_BODY_CLASS.allocate(vm, |_| ProcessBodyCell(Box::new(steps))),
            task_destination_realm,
        };

        // 4. Let reader be the result of getting a reader for body’s stream. If that threw an exception, then run
        //    errorSteps with that exception and return.
        let reader = match ReadableStream::get_a_reader(body.stream(), vm) {
            Ok(reader) => reader,
            Err(exception) => {
                read_all_bytes_steps.failure_steps(vm, exception_value(vm, realm, exception));
                return;
            }
        };

        // 5. Read all bytes from reader, given successSteps and errorSteps.
        ReadableStreamDefaultReader::read_all_bytes(vm, reader, ReadAllBytesSteps::FullyRead(read_all_bytes_steps));
    });
}

/// The processBodyChunk, the processEndOfBody and the processBodyError of
/// https://fetch.spec.whatwg.org/#body-incrementally-read
pub(crate) trait ProcessBodyIncrementally: Trace + 'static {
    fn process_body_chunk(&self, vm: &Vm, bytes: &[u8]);
    fn process_end_of_body(&self, vm: &Vm);
    fn process_body_error(&self, vm: &Vm);
}

/// What the read requests of an incrementally-read loop refer to.
pub(crate) struct IncrementalRead {
    reader: Ref<ReadableStreamDefaultReader>,
    /// The realm of the global object that is taskDestination.
    task_destination_realm: Gc<Realm>,
    /// The realm of the settings object of the realm of the reader's closed promise, which the loop continues in.
    continue_realm: Gc<Realm>,
    steps: Box<dyn ProcessBodyIncrementally>,
}

// SAFETY: The reader, the realms and the algorithms are all this holds that can point to cells.
unsafe impl Trace for IncrementalRead {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.reader.trace(visitor);
        self.task_destination_realm.trace(visitor);
        self.continue_realm.trace(visitor);
        self.steps.trace(visitor);
    }
}

static INCREMENTAL_READ_CLASS: EmbedderClass<IncrementalRead> = EmbedderClass::new("FetchIncrementalRead");

impl EmbedderValue for IncrementalRead {
    const CLASS: &'static EmbedderClass<Self> = &INCREMENTAL_READ_CLASS;
}

impl IncrementalRead {
    // chunk steps, given chunk
    pub(crate) fn chunk_steps(this: Gc<EmbedderCell<Self>>, vm: &Vm, chunk: Value) {
        // 1. Let continueAlgorithm be null.
        let typed_array = if chunk.is_object() {
            chunk.as_object().downcast::<TypedArrayBase>()
        } else {
            None
        };
        let task_destination = this.task_destination_realm.global_object();

        // 2. If chunk is not a Uint8Array object, then set continueAlgorithm to this step: run processBodyError given a
        //    TypeError.
        let Some(array) = typed_array.filter(|typed_array| typed_array.kind() == TypedArrayKind::Uint8Array) else {
            // 4. Queue a fetch task given continueAlgorithm and taskDestination.
            queue_a_fetch_task(vm, task_destination, this, |vm, this| this.steps.process_body_error(vm));
            return;
        };

        // 3. Otherwise:
        //    1. Let bytes be a copy of chunk.
        //    NOTE: Implementations are strongly encouraged to use an implementation strategy that avoids this copy
        //          where possible.
        // SAFETY: Copying the bytes neither runs script nor allocates a cell.
        let bytes = unsafe { BufferSource::TypedArray(array).with_bytes(<[u8]>::to_vec) };
        let bytes = ProcessBodyBytes {
            bytes: Rc::new(RefCell::new(bytes)),
        };

        //    2. Set continueAlgorithm to these steps:
        // 4. Queue a fetch task given continueAlgorithm and taskDestination.
        queue_a_fetch_task(vm, task_destination, (this, bytes), |vm, (this, bytes)| {
            // 1. Run processBodyChunk given bytes.
            this.steps
                .process_body_chunk(vm, &core::mem::take(&mut *bytes.bytes.borrow_mut()));

            // 2. Perform the incrementally-read loop given reader, taskDestination, processBodyChunk, processEndOfBody,
            //    and processBodyError.
            with_temporary_execution_context_and_callbacks(this.continue_realm, || incrementally_read_loop(vm, this));
        });
    }

    // close steps
    pub(crate) fn close_steps(this: Gc<EmbedderCell<Self>>, vm: &Vm) {
        // 1. Queue a fetch task given processEndOfBody and taskDestination.
        queue_a_fetch_task(vm, this.task_destination_realm.global_object(), this, |vm, this| {
            this.steps.process_end_of_body(vm);
        });
    }

    // error steps, given e
    pub(crate) fn error_steps(this: Gc<EmbedderCell<Self>>, vm: &Vm) {
        // 1. Queue a fetch task to run processBodyError given e, with taskDestination.
        queue_a_fetch_task(vm, this.task_destination_realm.global_object(), this, |vm, this| {
            this.steps.process_body_error(vm);
        });
    }
}

/// https://fetch.spec.whatwg.org/#body-incrementally-read
/// NB: The realm is that of the global object that is taskDestination, a principal realm.
pub(crate) fn incrementally_read(
    vm: &Vm,
    body: &CppBody,
    steps: impl ProcessBodyIncrementally,
    task_destination_realm: Gc<Realm>,
) {
    with_temporary_execution_context_and_callbacks(task_destination_realm, || {
        // 1. If taskDestination is null, then set taskDestination to the result of starting a new parallel queue.
        // NB: Every caller gives a global object.

        // 2. Let reader be the result of getting a reader for body’s stream.
        // NOTE: This operation will not throw an exception.
        let reader = ReadableStream::get_a_reader(body.stream(), vm).must();

        // 3. Perform the incrementally-read loop given reader, taskDestination, processBodyChunk, processEndOfBody, and
        //    processBodyError.
        let continue_realm = settings_object_of_realm(vm, reader.generic().closed_promise_realm()).realm();
        let read = INCREMENTAL_READ_CLASS.allocate(vm, |_| IncrementalRead {
            reader,
            task_destination_realm,
            continue_realm,
            steps: Box::new(steps),
        });
        incrementally_read_loop(vm, read);
    });
}

/// https://fetch.spec.whatwg.org/#incrementally-read-loop
fn incrementally_read_loop(vm: &Vm, read: Gc<EmbedderCell<IncrementalRead>>) {
    // 1. Let readRequest be the following read request:
    // NB: The steps of IncrementalRead are those of the read request.

    // 2. Read a chunk from reader given readRequest.
    readable_stream_default_reader_read(vm, read.reader, ReadRequest::IncrementallyRead(read));
}

/// https://fetch.spec.whatwg.org/#dom-body-textstream
pub(crate) fn text_stream(cx: &BrandedCallContext<'_>, body: Option<&CppBody>) -> WebIdlResult<Ref<ReadableStream>> {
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

/// The bytes of a multipart/form-data body, and a position in them.
struct MultipartLexer<'a> {
    input: &'a [u8],
    position: usize,
}

impl<'a> MultipartLexer<'a> {
    fn remaining(&self) -> &'a [u8] {
        &self.input[self.position..]
    }

    fn next_is(&self, bytes: &[u8]) -> bool {
        self.remaining().starts_with(bytes)
    }

    fn consume_specific(&mut self, bytes: &[u8]) -> bool {
        if !self.next_is(bytes) {
            return false;
        }
        self.position += bytes.len();
        true
    }

    fn consume_until(&mut self, mut stop: impl FnMut(&[u8]) -> bool) -> &'a [u8] {
        let start = self.position;
        while self.position < self.input.len() && !stop(self.remaining()) {
            self.position += 1;
        }
        &self.input[start..self.position]
    }

    fn consume_until_any_of(&mut self, bytes: &[u8]) -> &'a [u8] {
        self.consume_until(|remaining| bytes.contains(&remaining[0]))
    }

    fn error(&self, expected: &str) -> String {
        format!("Expected {expected} at position {}", self.position)
    }
}

fn is_http_newline(byte: u8) -> bool {
    matches!(byte, b'\n' | b'\r')
}

fn trim_http_tab_or_space_end(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|byte| !is_http_tab_or_space(*byte))
        .map_or(0, |index| index + 1);
    &bytes[..end]
}

/// The name, filename and contentType that parsing multipart/form-data headers results in.
#[derive(Default)]
struct MultipartFormDataHeader {
    name: Option<String>,
    filename: Option<String>,
    content_type: Option<String>,
}

// https://andreubotella.github.io/multipart-form-data/#parse-a-multipart-form-data-name
fn parse_multipart_form_data_name(lexer: &mut MultipartLexer<'_>) -> Result<String, String> {
    // 1. Assert: The byte at (position - 1) is 0x22 (").
    assert_eq!(lexer.input[lexer.position - 1], b'"');

    // 2. Let name be the result of collecting a sequence of bytes that are not 0x0A (LF), 0x0D (CR) or 0x22 ("), given
    //    position.
    let name = lexer.consume_until_any_of(b"\n\r\"");

    // 3. If the byte at position is not 0x22 ("), return failure. Otherwise, advance position by 1.
    if !lexer.consume_specific(b"\"") {
        return Err(lexer.error("\""));
    }

    // 4. Replace any occurrence of the following subsequences in name with the given byte:
    //    - "%0A" with 0x0A (LF)
    //    - "%0D" with 0x0D (CR)
    //    - "%22" with 0x22 (")
    let mut replaced = Vec::with_capacity(name.len());
    let mut index = 0;
    while index < name.len() {
        if name[index] == b'%' && index + 2 < name.len() {
            let byte = match &name[index..index + 3] {
                b"%0A" => Some(0x0A),
                b"%0D" => Some(0x0D),
                b"%22" => Some(0x22),
                _ => None,
            };
            if let Some(byte) = byte {
                replaced.push(byte);
                index += 3;
                continue;
            }
        }
        replaced.push(name[index]);
        index += 1;
    }

    // 5. Return the UTF-8 decoding without BOM of name.
    Ok(String::from_utf8_lossy(&replaced).into_owned())
}

// https://andreubotella.github.io/multipart-form-data/#parse-multipart-form-data-headers
fn parse_multipart_form_data_header(lexer: &mut MultipartLexer<'_>) -> Result<MultipartFormDataHeader, String> {
    // 1. Let name, filename and contentType be null.
    let mut header = MultipartFormDataHeader::default();

    // 2. While true:
    loop {
        // 1. If position points to a sequence of bytes starting with 0x0D 0x0A (CR LF):
        if lexer.next_is(b"\r\n") {
            // 1. If name is null, return failure.
            if header.name.is_none() {
                return Err("Missing name parameter in Content-Disposition header".into());
            }

            // 2. Return name, filename and contentType.
            return Ok(header);
        }

        // 2. Let header name be the result of collecting a sequence of bytes that are not 0x0A (LF), 0x0D (CR) or 0x3A
        //    (:), given position.
        let header_name = lexer.consume_until_any_of(b"\n\r:");

        // 3. Remove any HTTP tab or space bytes from the start or end of header name.
        let start = header_name
            .iter()
            .position(|byte| !is_http_tab_or_space(*byte))
            .unwrap_or(header_name.len());
        let header_name = trim_http_tab_or_space_end(&header_name[start..]);

        // 4. If header name does not match the field-name token production, return failure.
        if !is_header_name(header_name) {
            return Err(format!("Invalid header name {}", String::from_utf8_lossy(header_name)));
        }

        // 5. If the byte at position is not 0x3A (:), return failure.
        // 6. Advance position by 1.
        if !lexer.consume_specific(b":") {
            return Err(lexer.error(":"));
        }

        // 7. Collect a sequence of bytes that are HTTP tab or space bytes given position. (Do nothing with those bytes.)
        lexer.consume_until(|remaining| !is_http_tab_or_space(remaining[0]));

        // 8. Byte-lowercase header name and switch on the result:
        // -> `content-disposition`
        if header_name.eq_ignore_ascii_case(b"content-disposition") {
            // 1. Set name and filename to null.
            header.name = None;
            header.filename = None;

            // 2. If position does not point to a sequence of bytes starting with `form-data; name="`, return failure.
            // 3. Advance position so it points at the byte after the next 0x22 (") byte (the one in the sequence of
            //    bytes matched above).
            if !lexer.consume_specific(b"form-data; name=\"") {
                return Err(lexer.error("`form-data; name=\"`"));
            }

            // 4. Set name to the result of parsing a multipart/form-data name given input and position, if the result
            //    is not failure. Otherwise, return failure.
            header.name = Some(parse_multipart_form_data_name(lexer)?);

            // 5. If position points to a sequence of bytes starting with `; filename="`:
            //     1. Advance position so it points at the byte after the next 0x22 (") byte (the one in the sequence of
            //        bytes matched above).
            if lexer.consume_specific(b"; filename=\"") {
                // 2. Set filename to the result of parsing a multipart/form-data name given input and position, if the
                //    result is not failure. Otherwise, return failure.
                header.filename = Some(parse_multipart_form_data_name(lexer)?);
            }
        }
        // -> `content-type`
        else if header_name.eq_ignore_ascii_case(b"content-type") {
            // 1. Let header value be the result of collecting a sequence of bytes that are not 0x0A (LF) or 0x0D (CR),
            //    given position.
            let header_value = lexer.consume_until(|remaining| is_http_newline(remaining[0]));

            // 2. Remove any HTTP tab or space bytes from the end of header value.
            let header_value = trim_http_tab_or_space_end(header_value);

            // 3. Set contentType to the isomorphic decoding of header value.
            header.content_type = Some(header_value.iter().map(|byte| char::from(*byte)).collect());
        }
        // -> Otherwise
        else {
            // 1. Collect a sequence of bytes that are not 0x0A (LF) or 0x0D (CR), given position. (Do nothing with
            //    those bytes.)
            lexer.consume_until(|remaining| is_http_newline(remaining[0]));
        }

        // 9. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        //    Otherwise, advance position by 2 (past the newline).
        if !lexer.consume_specific(b"\r\n") {
            return Err(lexer.error("CRLF"));
        }
    }
}

// https://andreubotella.github.io/multipart-form-data/#multipart-form-data-parser
fn parse_multipart_form_data<'vm>(
    vm: &'vm Vm,
    input: &[u8],
    mime_type: &MimeType,
) -> Result<MarkedVec<'vm, Entry>, String> {
    // 1. Assert: mimeType’s essence is "multipart/form-data".
    // 2. If mimeType’s parameters["boundary"] does not exist, return failure. Otherwise, let boundary be the result of
    //    UTF-8 decoding mimeType’s parameters["boundary"].
    let Some((_, boundary)) = mime_type.parameters().find(|(name, _)| *name == "boundary") else {
        return Err("Missing boundary parameter in Content-Type header".into());
    };

    // 3. Let entry list be an empty entry list.
    let entry_list = MarkedVec::new(vm);

    // 4. Let position be a pointer to a byte in input, initially pointing at the first byte.
    let mut lexer = MultipartLexer { input, position: 0 };

    let boundary_with_dashes = format!("--{boundary}");
    let boundary_with_dashes = boundary_with_dashes.as_bytes();

    // 5. While true:
    loop {
        // 1. If position points to a sequence of bytes starting with 0x2D 0x2D (`--`) followed by boundary, advance
        //    position by 2 + the length of boundary. Otherwise, return failure.
        if !lexer.consume_specific(boundary_with_dashes) {
            return Err(lexer.error("`--` followed by boundary"));
        }

        // 2. If position points to the sequence of bytes 0x2D 0x2D 0x0D 0x0A (`--` followed by CR LF) followed by the
        //    end of input, return entry list.
        // NOTE: We do not require the input to end with CRLF to match the behavior of other browsers. According to RFC
        //       2046, we are to discard any text after the terminating `--`. See:
        //       https://datatracker.ietf.org/doc/html/rfc2046#page-22
        if lexer.next_is(b"--") {
            return Ok(entry_list);
        }

        // 3. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        // 4. Advance position by 2. (This skips past the newline.)
        if !lexer.consume_specific(b"\r\n") {
            return Err(lexer.error("CRLF"));
        }

        // 5. Let name, filename and contentType be the result of parsing multipart/form-data headers on input and
        //    position, if the result is not failure. Otherwise, return failure.
        let header = parse_multipart_form_data_header(&mut lexer)?;

        // 6. Advance position by 2. (This skips past the empty line that marks the end of the headers.)
        lexer.position = (lexer.position + 2).min(input.len());

        // 7. Let body be the empty byte sequence.
        // 8. Body loop: While position is not past the end of input:
        //      1. Append the code point at position to body.
        //      2. If body ends with boundary:
        //          1. Remove the last 4 + (length of boundary) bytes from body.
        //          2. Decrease position by 4 + (length of boundary).
        //          3. Break out of body loop.
        let mut body = lexer.consume_until(|remaining| remaining.starts_with(boundary_with_dashes));
        if lexer.next_is(boundary_with_dashes) {
            const TRAILING_CRLF_LENGTH: usize = 2;
            if body.len() >= TRAILING_CRLF_LENGTH {
                body = &body[..body.len() - TRAILING_CRLF_LENGTH];
                lexer.position -= TRAILING_CRLF_LENGTH;
            }
        }

        // 9. If position does not point to a sequence of bytes starting with 0x0D 0x0A (CR LF), return failure.
        //    Otherwise, advance position by 2.
        if !lexer.consume_specific(b"\r\n") {
            return Err(lexer.error("CRLF"));
        }

        // 10. If filename is not null:
        let value = if let Some(filename) = header.filename {
            // 1. If contentType is null, set contentType to "text/plain".
            let mut content_type = header.content_type.unwrap_or_else(|| "text/plain".into());

            // 2. If contentType is not an ASCII string, set contentType to the empty string.
            if !content_type.is_ascii() {
                content_type = String::new();
            }

            // 3. Let value be a new File object with name filename, type contentType, and body body.
            let options = file_property_bag(Utf16String::from_utf8(&content_type), None);
            let file = File::create(body.to_vec(), Utf16String::from_utf8(&filename), &options);
            FormDataEntryValue::File(allocate(vm, |_| file))
        }
        // 11. Otherwise:
        else {
            // 1. Let value be the UTF-8 decoding without BOM of body.
            FormDataEntryValue::USVString(UsvString::from_utf8(&String::from_utf8_lossy(body)))
        };

        // 12. Assert: name is a scalar value string and value is either a scalar value string or a File object.
        let name = header.name.expect("parsing the headers results in a name");

        // 13. Create an entry with name and value, and append it to entry list.
        entry_list.push((UsvString::from_utf8(&name), value));
    }
}

/// Steps 1 to 3 of https://fetch.spec.whatwg.org/#dom-body-formdata, given the bytes of the body and the MIME type of
/// the object: the FormData, or the message of the TypeError to throw.
fn form_data_from_bytes(vm: &Vm, mime_type: Option<MimeType>, bytes: &[u8]) -> Result<Ref<FormData>, String> {
    // 1. Let mimeType be the result of get the MIME type with this.
    // 2. If mimeType is non-null, then switch on mimeType’s essence and run the corresponding steps:
    if let Some(mime_type) = mime_type {
        let essence = mime_type.essence();
        // -> "multipart/form-data"
        if essence.type_ == "multipart" && essence.subtype == "form-data" {
            // 1. Parse bytes, using the value of the `boundary` parameter from mimeType, per the rules set forth in
            //    Returning Values from Forms: multipart/form-data. [RFC7578]
            // 2. If that fails for some reason, then throw a TypeError.
            let entry_list = parse_multipart_form_data(vm, bytes, &mime_type)
                .map_err(|message| format!("Failed to parse multipart form data: {message}"))?;

            // 3. Return a new FormData object, appending each entry, resulting from the parsing operation, to its
            //    entry list.
            return Ok(allocate(vm, |defer_gc| FormData::new(defer_gc, entry_list.to_vec())));
        }
        // -> "application/x-www-form-urlencoded"
        if essence.type_ == "application" && essence.subtype == "x-www-form-urlencoded" {
            // 1. Let entries be the result of parsing bytes.
            let entries = form_urlencoded::parse(bytes);

            // 2. Return a new FormData object whose entry list is entries.
            return Ok(allocate(vm, |defer_gc| {
                let entry_list = entries
                    .into_iter()
                    .map(|(name, value)| {
                        (
                            UsvString::from_utf8(&name),
                            FormDataEntryValue::USVString(UsvString::from_utf8(&value)),
                        )
                    })
                    .collect();
                FormData::new(defer_gc, entry_list)
            }));
        }
    }

    // 3. Throw a TypeError.
    Err("Mime type must be 'multipart/form-data' or 'application/x-www-form-urlencoded'".into())
}
