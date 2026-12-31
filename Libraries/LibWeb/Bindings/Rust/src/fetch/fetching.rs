/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fetching, https://fetch.spec.whatwg.org/#fetching, and the streams that it sets up for the body of a response,
//! https://fetch.spec.whatwg.org/#concept-http-network-fetch and https://fetch.spec.whatwg.org/#fetch-finale

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Realm, Trace, Value, Visitor, Vm};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{
    InterfaceCell, Ref, allocate, cell_into_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::exception_value;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, StoredPromise};
use crate::bindings::{Exception, MustNotThrow};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::CppRequest;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::{BodyBytes, ImmutableBytes};
use crate::streams::algorithms::{CancelAlgorithm, FlushAlgorithm, PullAlgorithm};
use crate::streams::cpp::{CppPromiseAlgorithm, CppSteps};
use crate::streams::read_request::ReadRequest;
use crate::streams::readable_stream::{ReadableStream, ReadableStreamReader, is_readable_stream_locked};
use crate::streams::readable_stream_default_reader::{
    ReadableStreamDefaultReader, readable_stream_default_reader_read,
};
use crate::streams::readable_stream_generic_reader::ReadableStreamGenericReader;
use crate::streams::transform_stream::TransformStream;
use crate::streams::underlying_source::ReadableStreamController;

unsafe extern "C" {
    fn web_resource_loader_is_initialized() -> bool;

    /// Cancels the reading of a Fetch::Fetching::BodyStreamPullSource, and returns the fetch controller that its
    /// cancelAlgorithm aborts, or null.
    fn web_fetch_body_stream_pull_source_cancel(pull_source: *mut c_void) -> *mut c_void;

    /// Returns the fetch controller.
    fn web_fetch_fetch(
        settings_object: *mut c_void,
        request: *mut c_void,
        algorithms: &FfiFetchAlgorithms,
        use_parallel_queue: bool,
    ) -> *mut c_void;
}

/// The algorithms of a fetch as LibWeb takes them, whose cells are null where there is none.
#[repr(C)]
struct FfiFetchAlgorithms {
    body_intent: BodyIntent,
    /// The cell of a ProcessRequestBodySteps.
    process_request_body: *mut c_void,
    /// The cell of a ProcessResponseSteps.
    process_response: *mut c_void,
    /// The cell of a ProcessResponseSteps.
    process_response_end_of_body: *mut c_void,
    /// The cell of a ProcessResponseConsumeBodySteps.
    process_response_consume_body: *mut c_void,
    /// A Fetch::Infrastructure::Body.
    request_body: *mut c_void,
    /// The realm that web_fetch_create_body_stream() is given.
    body_stream_realm: *mut c_void,
}

/// What follows the transmission of the body of a request.
pub(crate) trait ProcessRequestBody: Trace + 'static {
    /// https://fetch.spec.whatwg.org/#process-request-body
    fn process_request_body_chunk_length(&self, vm: &Vm, bytes_length: u64);

    /// https://fetch.spec.whatwg.org/#process-request-end-of-body
    fn process_request_end_of_body(&self, vm: &Vm);
}

struct ProcessRequestBodyCell(Box<dyn ProcessRequestBody>);

// SAFETY: The algorithms are all this holds.
unsafe impl Trace for ProcessRequestBodyCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }
}

static PROCESS_REQUEST_BODY_CLASS: EmbedderClass<ProcessRequestBodyCell> =
    EmbedderClass::new("FetchProcessRequestBody");

impl EmbedderValue for ProcessRequestBodyCell {
    const CLASS: &'static EmbedderClass<Self> = &PROCESS_REQUEST_BODY_CLASS;
}

#[derive(Clone, Copy, Trace)]
pub(crate) struct ProcessRequestBodySteps(Gc<EmbedderCell<ProcessRequestBodyCell>>);

impl ProcessRequestBodySteps {
    pub(crate) fn new(vm: &Vm, steps: impl ProcessRequestBody) -> Self {
        Self(PROCESS_REQUEST_BODY_CLASS.allocate(vm, |_| ProcessRequestBodyCell(Box::new(steps))))
    }

    /// # Safety
    ///
    /// `cell` must be the live cell of a ProcessRequestBodySteps.
    unsafe fn from_raw(cell: NonNull<c_void>) -> Self {
        // SAFETY: Guaranteed by the caller.
        Self(unsafe { Gc::from_non_null(cell.cast()) })
    }
}

/// # Safety
///
/// `process_request_body` must be the live cell of a ProcessRequestBodySteps.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_fetch_process_request_body_chunk_length(
    process_request_body: NonNull<c_void>,
    bytes_length: u64,
) {
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { ProcessRequestBodySteps::from_raw(process_request_body) };
    steps
        .0
        .0
        .process_request_body_chunk_length(Vm::of_this_thread(), bytes_length);
}

/// # Safety
///
/// `process_request_body` must be the live cell of a ProcessRequestBodySteps.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_fetch_process_request_end_of_body(process_request_body: NonNull<c_void>) {
    // SAFETY: Guaranteed by the caller.
    let steps = unsafe { ProcessRequestBodySteps::from_raw(process_request_body) };
    steps.0.0.process_request_end_of_body(Vm::of_this_thread());
}

/// An algorithm that is given a response: https://fetch.spec.whatwg.org/#process-response, or
/// https://fetch.spec.whatwg.org/#fetch-processresponseendofbody
pub(crate) trait ProcessResponse: Trace + 'static {
    /// As the process response, this runs once the headers of the response have arrived. Its body may still be on its
    /// way.
    fn process_response(&self, vm: &Vm, response: &CppResponseView);
}

struct ProcessResponseCell(Box<dyn ProcessResponse>);

// SAFETY: The algorithm is all this holds.
unsafe impl Trace for ProcessResponseCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }
}

static PROCESS_RESPONSE_CLASS: EmbedderClass<ProcessResponseCell> = EmbedderClass::new("FetchProcessResponse");

impl EmbedderValue for ProcessResponseCell {
    const CLASS: &'static EmbedderClass<Self> = &PROCESS_RESPONSE_CLASS;
}

#[derive(Clone, Copy, Trace)]
pub(crate) struct ProcessResponseSteps(Gc<EmbedderCell<ProcessResponseCell>>);

impl ProcessResponseSteps {
    pub(crate) fn new(vm: &Vm, steps: impl ProcessResponse) -> Self {
        Self(PROCESS_RESPONSE_CLASS.allocate(vm, |_| ProcessResponseCell(Box::new(steps))))
    }

    fn as_ptr(self) -> *mut c_void {
        self.0.as_ptr().cast()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_process_response(
    process_response: NonNull<c_void>,
    response: &LentCppCell<cpp_class::ResponseView>,
) {
    // SAFETY: LibWeb passes the cell of a ProcessResponseSteps, which the fetch keeps alive.
    let steps = unsafe { Gc::from_non_null(process_response.cast::<EmbedderCell<ProcessResponseCell>>()) };
    steps
        .0
        .process_response(response.vm(), &CppResponseView::from_lent(response));
}

/// https://fetch.spec.whatwg.org/#process-response-consume-body
pub(crate) trait ProcessResponseConsumeBody: Trace + 'static {
    fn process_response(&self, vm: &Vm, response: &CppResponseView, body_bytes: BodyBytes<'_>);

    /// Runs if the fetch was stopped before it processed its response, for the steps that ask for it with
    /// ProcessResponseConsumeBodySteps::process_stop_if_stopped_first(). `steps` are these steps, whose
    /// complete_stopped() must succeed before they complete the stopped fetch.
    fn process_stop(&self, _vm: &Vm, _steps: ProcessResponseConsumeBodySteps) {}
}

struct ProcessResponseConsumeBodyCell {
    steps: Box<dyn ProcessResponseConsumeBody>,
    responded: Cell<bool>,
    completed_stopped: Cell<bool>,
}

// SAFETY: The algorithm is all this holds that can point to cells.
unsafe impl Trace for ProcessResponseConsumeBodyCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.steps.trace(visitor);
    }
}

static PROCESS_RESPONSE_CONSUME_BODY_CLASS: EmbedderClass<ProcessResponseConsumeBodyCell> =
    EmbedderClass::new("FetchProcessResponseConsumeBody");

impl EmbedderValue for ProcessResponseConsumeBodyCell {
    const CLASS: &'static EmbedderClass<Self> = &PROCESS_RESPONSE_CONSUME_BODY_CLASS;
}

#[derive(Clone, Copy, Trace)]
pub(crate) struct ProcessResponseConsumeBodySteps(Gc<EmbedderCell<ProcessResponseConsumeBodyCell>>);

impl ProcessResponseConsumeBodySteps {
    pub(crate) fn new(vm: &Vm, steps: impl ProcessResponseConsumeBody) -> Self {
        Self(
            PROCESS_RESPONSE_CONSUME_BODY_CLASS.allocate(vm, |_| ProcessResponseConsumeBodyCell {
                steps: Box::new(steps),
                responded: Cell::new(false),
                completed_stopped: Cell::new(false),
            }),
        )
    }

    /// Runs process_stop() of the steps if `controller` is stopped before they processed the response. A stopped fetch
    /// never processes it.
    pub(crate) fn process_stop_if_stopped_first(self, vm: &Vm, controller: &CppFetchController) {
        controller.set_stop_steps(vm, self, |vm, steps| {
            if !steps.0.responded.get() {
                steps.0.steps.process_stop(vm, steps);
            }
        });
    }

    /// Marks the fetch as completed by its stop, unless its response was processed already. A response that arrives
    /// after that is not processed, as a task that delivers the body can outlive the stop.
    pub(crate) fn complete_stopped(self) -> bool {
        if self.0.responded.get() {
            return false;
        }
        self.0.completed_stopped.set(true);
        true
    }

    pub(crate) fn as_ptr(self) -> *mut c_void {
        self.0.as_ptr().cast()
    }
}

/// The body bytes are null where the body is null or, with `is_failure`, where reading it failed.
#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_process_response_consume_body(
    process_response_consume_body: NonNull<c_void>,
    response: &LentCppCell<cpp_class::ResponseView>,
    is_failure: bool,
    body_bytes: Option<&ImmutableBytes>,
) {
    let vm = response.vm();
    let response = CppResponseView::from_lent(response);
    let body_bytes = match body_bytes {
        Some(body_bytes) => BodyBytes::ByteSequence(body_bytes),
        None if is_failure => BodyBytes::Failure,
        None => BodyBytes::Null,
    };
    // SAFETY: LibWeb passes the cell of a ProcessResponseConsumeBodySteps, which the fetch keeps alive.
    let steps = unsafe {
        Gc::from_non_null(process_response_consume_body.cast::<EmbedderCell<ProcessResponseConsumeBodyCell>>())
    };
    if steps.completed_stopped.get() {
        return;
    }
    steps.responded.set(true);
    steps.steps.process_response(vm, &response, body_bytes);
}

/// Who consumes the body of the response.
/// NB: The values are those of Fetch::Engine::BodyIntent.
#[repr(u8)]
#[derive(Clone, Copy)]
pub(crate) enum BodyIntent {
    DeliverStreamToConsumerAgent = 0,
    ConsumeForCallback = 1,
    DrainAndDiscard = 2,
    SyncAccumulate = 3,
}

/// The algorithms that a fetch is given.
pub(crate) struct FetchAlgorithms {
    pub(crate) body_intent: BodyIntent,
    pub(crate) process_request_body: Option<ProcessRequestBodySteps>,
    pub(crate) process_response: Option<ProcessResponseSteps>,
    pub(crate) process_response_end_of_body: Option<ProcessResponseSteps>,
    pub(crate) process_response_consume_body: Option<ProcessResponseConsumeBodySteps>,
    /// AD-HOC: The body of the request, whose stream fetching reads, as the request holds no more than its source and
    ///         length. Its reader is acquired as the fetch starts, not when fetching reads the stream, so that script
    ///         cannot lock the stream first.
    pub(crate) request_body: Option<CppBody>,
    /// The realm that script sees the response in, which its body streams are created in. That may be the realm of
    /// another world than the main one, which a settings object does not tell apart. Without one, it is the principal
    /// realm of the settings object.
    pub(crate) body_stream_realm: Option<Gc<Realm>>,
}

impl FetchAlgorithms {
    /// Algorithms that are all null.
    pub(crate) fn new(body_intent: BodyIntent) -> Self {
        Self {
            body_intent,
            process_request_body: None,
            process_response: None,
            process_response_end_of_body: None,
            process_response_consume_body: None,
            request_body: None,
            body_stream_realm: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum UseParallelQueue {
    Yes,
    No,
}

/// Whether the process has a resource loader. A utility that only parses documents has none, and cannot fetch.
pub(crate) fn has_resource_loader() -> bool {
    // SAFETY: This only reads whether there is one.
    unsafe { web_resource_loader_is_initialized() }
}

/// https://fetch.spec.whatwg.org/#concept-fetch
pub(crate) fn fetch(
    settings_object: &CppEnvironmentSettingsObject,
    request: &CppRequest,
    algorithms: &FetchAlgorithms,
    use_parallel_queue: UseParallelQueue,
) -> CppFetchController {
    let null = core::ptr::null_mut();
    let ffi_algorithms = FfiFetchAlgorithms {
        body_intent: algorithms.body_intent,
        process_request_body: algorithms
            .process_request_body
            .map_or(null, |steps| steps.0.as_ptr().cast()),
        process_response: algorithms.process_response.map_or(null, ProcessResponseSteps::as_ptr),
        process_response_end_of_body: algorithms
            .process_response_end_of_body
            .map_or(null, ProcessResponseSteps::as_ptr),
        process_response_consume_body: algorithms
            .process_response_consume_body
            .map_or(null, ProcessResponseConsumeBodySteps::as_ptr),
        request_body: algorithms.request_body.as_ref().map_or(null, CppBody::as_ptr),
        body_stream_realm: algorithms.body_stream_realm.map_or(null, |realm| realm.as_ptr().cast()),
    };
    // SAFETY: The settings object, the request and the cells are live, and LibWeb returns a live fetch controller.
    unsafe {
        CppFetchController::from_raw(web_fetch_fetch(
            settings_object.as_ptr(),
            request.as_ptr(),
            &ffi_algorithms,
            use_parallel_queue == UseParallelQueue::Yes,
        ))
    }
}

/// A new ReadableStream in the realm, for a body of the response of a fetch.
///
/// # Safety
///
/// `realm` must be the live body_stream_realm of a fetch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_fetch_create_body_stream(realm: NonNull<c_void>) -> *mut c_void {
    // SAFETY: Guaranteed by the caller.
    let realm = unsafe { Gc::<Realm>::from_non_null(realm.cast()) };
    cell_into_abi(allocate(Vm::of_this_thread(), |_| ReadableStream::new(realm)))
}

/// The source of the chunks of the body stream of an HTTP-network fetch, a Fetch::Fetching::BodyStreamPullSource.
#[derive(Clone, Trace)]
pub(crate) struct CppBodyStreamPullSource(CppCell);

impl CppBodyStreamPullSource {
    /// The cancelAlgorithm of the stream, given reason.
    pub(crate) fn cancel_algorithm(&self, cx: &BrandedCallContext<'_>, reason: Value) -> StoredPromise {
        // SAFETY: The cell is a live BodyStreamPullSource, which returns a live fetch controller or null.
        let controller = unsafe { web_fetch_body_stream_pull_source_cancel(self.0.as_ptr()) };

        // An algorithm that aborts fetchParams’s controller with reason, given reason.
        if !controller.is_null() {
            // SAFETY: The fetch controller is live.
            unsafe { CppFetchController::from_raw(controller) }.abort_with_error(cx.vm(), cx.realm(), Some(reason));
        }
        StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED)
    }
}

/// Sets the body stream of an HTTP-network fetch up with byte reading support, with the pullAlgorithm that C++ gives
/// and the cancelAlgorithm of the pull source: https://fetch.spec.whatwg.org/#concept-http-network-fetch, step 13.
#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_set_up_body_stream(
    stream: &InterfaceCell,
    pull_algorithm: &LentCppCell<cpp_class::PromiseAlgorithm>,
    pull_source: &LentCppCell<cpp_class::BodyStreamPullSource>,
) {
    let vm = Vm::of_this_thread();
    let (stream, pull_algorithm, pull_source) = (
        stream.object::<ReadableStream>(),
        CppPromiseAlgorithm::from_lent(pull_algorithm),
        CppBodyStreamPullSource(CppCell::from_lent(pull_source)),
    );
    // NB: The stream is set up in the realm that it was created in.
    with_call_context(vm, stream.realm(), |cx| {
        ReadableStream::set_up_with_byte_reading_support(
            stream,
            cx,
            PullAlgorithm::WithByteReadingSupport(Some(pull_algorithm)),
            CancelAlgorithm::BodyStreamPullSource(pull_source),
            0.0,
        );
    });
}

/// AD-HOC: The forwarding of the chunks of a response body's readable byte stream into another readable byte stream,
///         which runs processResponseEndOfBody once the stream has no more chunks.
#[derive(Trace)]
pub(crate) struct ResponseBodyForwarding {
    reader: Ref<ReadableStreamDefaultReader>,
    destination: Ref<ReadableStream>,
    process_response_end_of_body: CppSteps,
}

static RESPONSE_BODY_FORWARDING_CLASS: EmbedderClass<ResponseBodyForwarding> =
    EmbedderClass::new("FetchResponseBodyForwarding");

impl EmbedderValue for ResponseBodyForwarding {
    const CLASS: &'static EmbedderClass<Self> = &RESPONSE_BODY_FORWARDING_CLASS;
}

impl ResponseBodyForwarding {
    /// The pullAlgorithm of the destination, which reads one chunk of the source into it.
    pub(crate) fn pull_algorithm(this: Gc<EmbedderCell<Self>>, cx: &BrandedCallContext<'_>) -> StoredPromise {
        let promise = StoredPromise::create(cx.vm(), cx.realm());
        readable_stream_default_reader_read(
            cx.vm(),
            this.reader,
            ReadRequest::ForwardResponseBody {
                forwarding: this,
                promise,
            },
        );
        promise
    }

    /// The cancelAlgorithm of the destination, which cancels the source.
    pub(crate) fn cancel_algorithm(&self, vm: &Vm, reason: Value) -> StoredPromise {
        ReadableStreamGenericReader::cancel(
            vm,
            ReadableStreamReader::ReadableStreamDefaultReader(self.reader),
            Some(reason),
        )
    }

    /// The chunk steps of the read request of a pull, given the promise of the pull.
    pub(crate) fn read_request_chunk_steps(&self, vm: &Vm, promise: StoredPromise, chunk: Value) {
        if ReadableStream::enqueue(self.destination, vm, chunk).is_err() {
            let error = exception_value(
                vm,
                promise.realm(),
                Exception::type_error("Response body chunk could not be enqueued"),
            );
            ReadableStream::error(self.destination, vm, error);
        }
        promise.resolve(vm, ());
    }

    /// The close steps of the read request of a pull, given the promise of the pull.
    pub(crate) fn read_request_close_steps(&self, vm: &Vm, promise: StoredPromise) {
        // NB: Canceling the destination cancels the source, which closes this read request. As with a TransformStream
        //     whose readable side is canceled, processResponseEndOfBody does not run then.
        if self.destination.is_readable() {
            // NB: Like the flush algorithm of a TransformStream, run processResponseEndOfBody before the stream closes,
            //     so that it runs before anything that waits for the stream to close.
            self.process_response_end_of_body.call();
            ReadableStream::close(self.destination, vm);
        }
        promise.resolve(vm, ());
    }

    /// The error steps of the read request of a pull, given the promise of the pull.
    pub(crate) fn read_request_error_steps(&self, vm: &Vm, promise: StoredPromise, error: Value) {
        ReadableStream::error(self.destination, vm, error);
        promise.resolve(vm, ());
    }
}

/// The stream that the body of a response gets for the consumer of a fetch, given the body's stream and
/// processResponseEndOfBody: https://fetch.spec.whatwg.org/#fetch-finale, step 8 for a non-null body. It is created in
/// the realm of the body's stream, which is the realm that started the fetch.
#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_response_body_stream_for_consumer(
    stream: &InterfaceCell,
    process_response_end_of_body: &LentCppCell<cpp_class::Steps>,
) -> *mut c_void {
    let vm = stream.vm();
    let (stream, process_response_end_of_body) = (
        stream.object::<ReadableStream>(),
        CppSteps::from_lent(process_response_end_of_body),
    );
    let realm = stream.realm();
    with_call_context(vm, realm, |cx| {
        let new_stream = with_temporary_execution_context_and_callbacks(realm, || {
            // AD-HOC: Piping a readable byte stream through a TransformStream results in a stream without byte reading
            //         support, which can no longer be read with a BYOB reader. Response bodies remain readable byte streams
            //         in other browsers, so forward the chunks of such a stream into a new readable byte stream instead,
            //         and run processResponseEndOfBody once there are no more chunks, as the flush algorithm below would.
            let is_readable_byte_stream = matches!(
                stream.controller(),
                Some(ReadableStreamController::ReadableByteStreamController(_))
            );
            if is_readable_byte_stream && !is_readable_stream_locked(stream) {
                let reader = ReadableStream::get_a_reader(stream, vm).must();
                let destination = allocate(vm, |_| ReadableStream::new(realm));
                let forwarding = RESPONSE_BODY_FORWARDING_CLASS.allocate(vm, |_| ResponseBodyForwarding {
                    reader,
                    destination,
                    process_response_end_of_body,
                });
                ReadableStream::set_up_with_byte_reading_support(
                    destination,
                    cx,
                    PullAlgorithm::ForwardResponseBody(forwarding),
                    CancelAlgorithm::ForwardResponseBody(forwarding),
                    0.0,
                );
                return destination;
            }

            // 1. Let transformStream be a new TransformStream.
            // 2. Let identityTransformAlgorithm be an algorithm which, given chunk, enqueues chunk in transformStream.
            // 3. Set up transformStream with transformAlgorithm set to identityTransformAlgorithm and flushAlgorithm set to
            //    processResponseEndOfBody.
            let transform_stream =
                TransformStream::create_identity(cx, FlushAlgorithm::RunSteps(process_response_end_of_body));

            // 4. Set internalResponse’s body’s stream to the result of internalResponse’s body’s stream piped through
            //    transformStream.
            ReadableStream::piped_through(stream, vm, transform_stream, false, false, false, None)
        });
        cell_into_abi(new_stream)
    })
}
