/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The streams that fetching sets up for the body of a response, https://fetch.spec.whatwg.org/#concept-http-network-fetch
//! and https://fetch.spec.whatwg.org/#fetch-finale

use core::ffi::c_void;

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Trace, Value, Vm};

use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{
    InterfaceCell, Ref, allocate, cell_into_abi, with_temporary_execution_context_and_callbacks,
};
use crate::bindings::promise::{
    WebIdlPromise, create_promise, create_resolved_promise, exception_value, promise_realm, resolve_promise,
};
use crate::bindings::{CallContext, Exception, MustNotThrow};
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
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
    /// Cancels the reading of a Fetch::Fetching::BodyStreamPullSource, and returns the fetch controller that its
    /// cancelAlgorithm aborts, or null.
    fn web_fetch_body_stream_pull_source_cancel(pull_source: *mut c_void) -> *mut c_void;
}

/// The source of the chunks of the body stream of an HTTP-network fetch, a Fetch::Fetching::BodyStreamPullSource.
#[derive(Clone, Trace)]
pub(crate) struct CppBodyStreamPullSource(CppCell);

impl CppBodyStreamPullSource {
    /// The cancelAlgorithm of the stream, given reason.
    pub(crate) fn cancel_algorithm(&self, cx: &CallContext, reason: Value) -> WebIdlPromise {
        // SAFETY: The cell is a live BodyStreamPullSource, which returns a live fetch controller or null.
        let controller = unsafe { web_fetch_body_stream_pull_source_cancel(self.0.as_ptr()) };

        // An algorithm that aborts fetchParams’s controller with reason, given reason.
        if !controller.is_null() {
            // SAFETY: The fetch controller is live.
            unsafe { CppFetchController::from_raw(controller) }.abort_with_error(cx.vm(), cx.realm(), Some(reason));
        }
        create_resolved_promise(cx.vm(), cx.realm(), Value::UNDEFINED)
    }
}

/// Sets the body stream of an HTTP-network fetch up with byte reading support, with the pullAlgorithm that C++ gives
/// and the cancelAlgorithm of the pull source: https://fetch.spec.whatwg.org/#concept-http-network-fetch, step 13.
#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_set_up_body_stream(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    stream: &InterfaceCell,
    pull_algorithm: &LentCppCell<cpp_class::PromiseAlgorithm>,
    pull_source: &LentCppCell<cpp_class::BodyStreamPullSource>,
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    let (stream, pull_algorithm, pull_source) = (
        stream.object::<ReadableStream>(),
        CppPromiseAlgorithm::from_lent(pull_algorithm),
        CppBodyStreamPullSource(CppCell::from_lent(pull_source)),
    );
    ReadableStream::set_up_with_byte_reading_support(
        stream,
        &CallContext::new(vm, realm),
        PullAlgorithm::WithByteReadingSupport(Some(pull_algorithm)),
        CancelAlgorithm::BodyStreamPullSource(pull_source),
        0.0,
    );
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
    pub(crate) fn pull_algorithm(this: Gc<EmbedderCell<Self>>, cx: &CallContext) -> WebIdlPromise {
        let promise = create_promise(cx.vm(), cx.realm());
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
    pub(crate) fn cancel_algorithm(&self, vm: &Vm, reason: Value) -> WebIdlPromise {
        ReadableStreamGenericReader::cancel(
            vm,
            ReadableStreamReader::ReadableStreamDefaultReader(self.reader),
            Some(reason),
        )
    }

    /// The chunk steps of the read request of a pull, given the promise of the pull.
    pub(crate) fn read_request_chunk_steps(&self, vm: &Vm, promise: WebIdlPromise, chunk: Value) {
        if ReadableStream::enqueue(self.destination, vm, chunk).is_err() {
            let error = exception_value(
                vm,
                promise_realm(promise),
                Exception::type_error("Response body chunk could not be enqueued"),
            );
            ReadableStream::error(self.destination, vm, error);
        }
        resolve_promise(vm, promise, Value::UNDEFINED);
    }

    /// The close steps of the read request of a pull, given the promise of the pull.
    pub(crate) fn read_request_close_steps(&self, vm: &Vm, promise: WebIdlPromise) {
        // NB: Canceling the destination cancels the source, which closes this read request. As with a TransformStream
        //     whose readable side is canceled, processResponseEndOfBody does not run then.
        if self.destination.is_readable() {
            // NB: Like the flush algorithm of a TransformStream, run processResponseEndOfBody before the stream closes,
            //     so that it runs before anything that waits for the stream to close.
            self.process_response_end_of_body.call();
            ReadableStream::close(self.destination, vm);
        }
        resolve_promise(vm, promise, Value::UNDEFINED);
    }

    /// The error steps of the read request of a pull, given the promise of the pull.
    pub(crate) fn read_request_error_steps(&self, vm: &Vm, promise: WebIdlPromise, error: Value) {
        ReadableStream::error(self.destination, vm, error);
        resolve_promise(vm, promise, Value::UNDEFINED);
    }
}

/// The stream that the body of a response gets for the consumer of a fetch, given the body's stream and
/// processResponseEndOfBody: https://fetch.spec.whatwg.org/#fetch-finale, step 8 for a non-null body.
#[unsafe(no_mangle)]
pub extern "C" fn web_fetch_response_body_stream_for_consumer(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    stream: &InterfaceCell,
    process_response_end_of_body: &LentCppCell<cpp_class::Steps>,
) -> *mut c_void {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    let (stream, process_response_end_of_body) = (
        stream.object::<ReadableStream>(),
        CppSteps::from_lent(process_response_end_of_body),
    );
    let cx = CallContext::new(vm, realm);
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
                &cx,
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
            TransformStream::create_identity(&cx, FlushAlgorithm::RunSteps(process_response_end_of_body));

        // 4. Set internalResponse’s body’s stream to the result of internalResponse’s body’s stream piped through
        //    transformStream.
        ReadableStream::piped_through(stream, vm, transform_stream, false, false, false, None)
    });
    cell_into_abi(new_stream)
}
