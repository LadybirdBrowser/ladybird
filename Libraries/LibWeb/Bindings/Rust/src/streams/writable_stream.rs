/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WritableStream, https://streams.spec.whatwg.org/#ws-class, and the abstract operations that work with writable
//! streams, https://streams.spec.whatwg.org/#ws-abstract-ops

use std::collections::VecDeque;

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{DeferGc, Gc, GcRefCell, MarkedVec, Realm, Trace, Value, Vm};

use crate::bindings::conversions::FromJs;
use crate::bindings::interface::{Ref, Wrappable, allocate, with_temporary_execution_context_and_callbacks};
use crate::bindings::structured_data::{TransferDataReader, TransferDataWriter, Transferable};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue};
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::file_system::file_system_writable_file_stream::FileSystemWritableFileStream;
use crate::streams::abstract_operations::is_non_negative_number;
use crate::streams::algorithms::{AbortAlgorithm, CloseAlgorithm, SizeAlgorithm, StartAlgorithm, WriteAlgorithm};
use crate::streams::cross_realm_transform::{
    create_entangled_ports, deserialize_message_port, serialize_message_port, set_up_cross_realm_transform_readable,
    set_up_cross_realm_transform_writable,
};
use crate::streams::queuing_strategy::{QueuingStrategy, extract_high_water_mark, extract_size_algorithm};
use crate::streams::readable_stream::ReadableStream;
use crate::streams::readable_stream_pipe_to::readable_stream_pipe_to;
use crate::streams::underlying_sink::UnderlyingSink;
use crate::streams::writable_stream_default_controller::{
    WritableStreamDefaultController, set_up_writable_stream_default_controller,
    set_up_writable_stream_default_controller_from_underlying_sink, writable_stream_default_controller_close,
};
use crate::streams::writable_stream_default_writer::{
    WritableStreamDefaultWriter, writable_stream_default_writer_ensure_ready_promise_rejected,
};

// https://streams.spec.whatwg.org/#writablestream-state
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WritableStreamState {
    Writable,
    Closed,
    Erroring,
    Errored,
}

// https://streams.spec.whatwg.org/#pending-abort-request
#[derive(Clone, Copy, Trace)]
pub(crate) struct PendingAbortRequest {
    // https://streams.spec.whatwg.org/#pending-abort-request-promise
    pub(crate) promise: StoredPromise,
    // https://streams.spec.whatwg.org/#pending-abort-request-reason
    pub(crate) reason: StoredValue,
    // https://streams.spec.whatwg.org/#pending-abort-request-was-already-erroring
    #[gc(untraced)]
    pub(crate) was_already_erroring: bool,
}

/// An object of WritableStream or of FileSystemWritableFileStream, which inherits from it.
#[derive(Clone, Copy, Trace)]
pub(crate) enum AnyWritableStream {
    WritableStream(Ref<WritableStream>),
    FileSystemWritableFileStream(Ref<FileSystemWritableFileStream>),
}

impl AnyWritableStream {
    /// The WritableStream that the object is, which the abstract operations of the Streams Standard work on.
    pub(crate) fn stream(self) -> Ref<WritableStream> {
        match self {
            Self::WritableStream(stream) => stream,
            Self::FileSystemWritableFileStream(stream) => stream.stream(),
        }
    }
}

// https://streams.spec.whatwg.org/#writablestream
#[derive(Trace)]
pub(crate) struct WritableStream {
    /// The cell of the stream, which the stream hands to the abstract operations that its methods perform on it.
    /// NB: An object of an interface that inherits from WritableStream owns a WritableStream of its own, on which a
    ///     method of WritableStream that is called on that object runs. It has no cell to run on other than this.
    this: Cell<Option<Ref<WritableStream>>>,
    /// The realm of the stream, which its promises and the results of its operations are created in.
    realm: Cell<Gc<Realm>>,
    // https://streams.spec.whatwg.org/#writablestream-backpressure
    backpressure: Cell<bool>,
    // https://streams.spec.whatwg.org/#writablestream-closerequest
    close_request: Cell<Option<StoredPromise>>,
    // https://streams.spec.whatwg.org/#writablestream-controller
    controller: Cell<Option<Ref<WritableStreamDefaultController>>>,
    // https://streams.spec.whatwg.org/#writablestream-detached
    detached: Cell<bool>,
    // https://streams.spec.whatwg.org/#writablestream-inflightwriterequest
    in_flight_write_request: Cell<Option<StoredPromise>>,
    // https://streams.spec.whatwg.org/#writablestream-inflightcloserequest
    in_flight_close_request: Cell<Option<StoredPromise>>,
    // https://streams.spec.whatwg.org/#writablestream-pendingabortrequest
    pending_abort_request: Cell<Option<PendingAbortRequest>>,
    // https://streams.spec.whatwg.org/#writablestream-state
    #[gc(untraced)]
    state: Cell<WritableStreamState>,
    // https://streams.spec.whatwg.org/#writablestream-storederror
    stored_error: Cell<StoredValue>,
    // https://streams.spec.whatwg.org/#writablestream-writer
    writer: Cell<Option<Ref<WritableStreamDefaultWriter>>>,
    // https://streams.spec.whatwg.org/#writablestream-writerequests
    write_requests: GcRefCell<VecDeque<StoredPromise>>,
}

impl Wrappable for WritableStream {}

impl WritableStream {
    /// A new WritableStream in the realm, which InitializeWritableStream has initialized.
    pub(crate) fn allocate(vm: &Vm, realm: Gc<Realm>) -> Ref<Self> {
        let stream = allocate(vm, |defer_gc| Self::new(defer_gc, realm));
        stream.this.set(Some(stream));
        stream
    }

    fn new(_: &DeferGc<'_>, realm: Gc<Realm>) -> Self {
        Self {
            this: Cell::new(None),
            realm: Cell::new(realm),
            backpressure: Cell::new(false),
            close_request: Cell::new(None),
            controller: Cell::new(None),
            detached: Cell::new(false),
            in_flight_write_request: Cell::new(None),
            in_flight_close_request: Cell::new(None),
            pending_abort_request: Cell::new(None),
            state: Cell::new(WritableStreamState::Writable),
            stored_error: Cell::new(StoredValue::UNDEFINED),
            writer: Cell::new(None),
            write_requests: GcRefCell::new(VecDeque::new()),
        }
    }

    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm.get()
    }

    fn this(&self) -> Ref<Self> {
        self.this.get().expect("a stream knows its cell once it is allocated")
    }

    /// Runs the steps with a context of the realm of the stream.
    pub(crate) fn with_context<R>(&self, vm: &Vm, steps: impl for<'w> FnOnce(&BrandedCallContext<'w>) -> R) -> R {
        with_call_context(vm, self.realm(), steps)
    }

    pub(crate) fn state(&self) -> WritableStreamState {
        self.state.get()
    }

    pub(crate) fn stored_error(&self) -> Value {
        self.stored_error.get().raw()
    }

    pub(crate) fn writer(&self) -> Option<Ref<WritableStreamDefaultWriter>> {
        self.writer.get()
    }

    pub(crate) fn controller(&self) -> Option<Ref<WritableStreamDefaultController>> {
        self.controller.get()
    }

    pub(crate) fn set_controller(&self, controller: Option<Ref<WritableStreamDefaultController>>) {
        self.controller.set(controller);
    }

    pub(crate) fn set_writer(&self, writer: Option<Ref<WritableStreamDefaultWriter>>) {
        self.writer.set(writer);
    }

    pub(crate) fn in_flight_write_request(&self) -> Option<StoredPromise> {
        self.in_flight_write_request.get()
    }

    /// Takes the stream's [[writeRequests]], leaving an empty list.
    fn take_write_requests<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, StoredPromise> {
        let write_requests = MarkedVec::with_capacity(vm, self.write_requests.borrow().len());
        for write_request in self.write_requests.borrow().iter() {
            write_requests.push(*write_request);
        }
        self.write_requests.borrow_mut(vm).clear();
        write_requests
    }

    // https://streams.spec.whatwg.org/#ws-constructor
    pub(crate) fn construct<'w>(
        cx: &mut BrandedCallContext<'w>,
        underlying_sink: Option<world::Object<'w>>,
        strategy: QueuingStrategy,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. If underlyingSink is missing, set it to null.
        let underlying_sink = underlying_sink.map_or(Value::NULL, |sink| Value::from_object(sink.raw()));

        // 2. Let underlyingSinkDict be underlyingSink, converted to an IDL value of type UnderlyingSink.
        let underlying_sink_dict = UnderlyingSink::from_js(cx.vm(), underlying_sink)?;

        // 3. If underlyingSinkDict["type"] exists, throw a RangeError exception.
        if underlying_sink_dict.r#type.is_some() {
            return Err(Exception::range_error("Invalid use of reserved key 'type'"));
        }

        // 4. Perform ! InitializeWritableStream(this).
        let this = Self::allocate(cx.vm(), cx.realm());

        // 5. Let sizeAlgorithm be ! ExtractSizeAlgorithm(strategy).
        let size_algorithm = extract_size_algorithm(&strategy);

        // 6. Let highWaterMark be ? ExtractHighWaterMark(strategy, 1).
        let high_water_mark = extract_high_water_mark(&strategy, 1.0)?;

        // 7. Perform ? SetUpWritableStreamDefaultControllerFromUnderlyingSink(this, underlyingSink, underlyingSinkDict,
        //    highWaterMark, sizeAlgorithm).
        set_up_writable_stream_default_controller_from_underlying_sink(
            cx,
            this,
            underlying_sink,
            underlying_sink_dict,
            high_water_mark,
            size_algorithm,
        )?;
        Ok(this)
    }

    // https://streams.spec.whatwg.org/#writablestream-set-up
    pub(crate) fn set_up(
        this: Ref<Self>,
        cx: &BrandedCallContext<'_>,
        write_algorithm: WriteAlgorithm,
        close_algorithm_wrapper: CloseAlgorithm,
        abort_algorithm_wrapper: AbortAlgorithm,
        high_water_mark: f64,
    ) {
        // 1. Let startAlgorithm be an algorithm that returns undefined.
        let start_algorithm = StartAlgorithm::ReturnsUndefined;

        // 2. Let closeAlgorithmWrapper be an algorithm that runs these steps:
        // 3. Let abortAlgorithmWrapper be an algorithm that runs these steps given a value reason:
        // NB: The caller gives the wrappers, which return a promise resolved with undefined when no closeAlgorithm or
        //     abortAlgorithm is given.

        // 4. If sizeAlgorithm was not given, then set it to an algorithm that returns 1.
        let size_algorithm = SizeAlgorithm::ReturnsOne;

        // 5. Perform ! InitializeWritableStream(stream).
        initialize_writable_stream(cx.vm(), this);

        // 6. Let controller be a new WritableStreamDefaultController.
        let controller = allocate(cx.vm(), WritableStreamDefaultController::new);

        // 7. Perform ! SetUpWritableStreamDefaultController(stream, controller, startAlgorithm, writeAlgorithm,
        //    closeAlgorithmWrapper, abortAlgorithmWrapper, highWaterMark, sizeAlgorithm).
        set_up_writable_stream_default_controller(
            cx,
            this,
            controller,
            start_algorithm,
            write_algorithm,
            close_algorithm_wrapper,
            abort_algorithm_wrapper,
            high_water_mark,
            size_algorithm,
        )
        .must();
    }

    // https://streams.spec.whatwg.org/#ws-locked
    pub(crate) fn locked(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // 1. Return ! IsWritableStreamLocked(this).
        Ok(is_writable_stream_locked(self.this()))
    }

    // https://streams.spec.whatwg.org/#ws-abort
    pub(crate) fn abort<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        reason: Option<world::Value<'w>>,
    ) -> WebIdlResult<world::Promise<'w>> {
        let this = self.this();

        // 1. If ! IsWritableStreamLocked(this) is true, return a promise rejected with a TypeError exception.
        if is_writable_stream_locked(this) {
            let exception = Exception::type_error("Cannot abort a locked stream");
            return Ok(StoredPromise::create_rejected_with_exception(cx.vm(), cx.realm(), exception).load(cx));
        }

        // 2. Return ! WritableStreamAbort(this, reason).
        Ok(writable_stream_abort(cx, this, reason.map_or(Value::UNDEFINED, world::Value::raw)).load(cx))
    }

    // https://streams.spec.whatwg.org/#ws-close
    pub(crate) fn close<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
        let this = self.this();

        // 1. If ! IsWritableStreamLocked(this) is true, return a promise rejected with a TypeError exception.
        if is_writable_stream_locked(this) {
            let exception = Exception::type_error("Cannot close a locked stream");
            return Ok(StoredPromise::create_rejected_with_exception(cx.vm(), cx.realm(), exception).load(cx));
        }

        // 2. If ! WritableStreamCloseQueuedOrInFlight(this) is true, return a promise rejected with a TypeError
        //    exception.
        if writable_stream_close_queued_or_in_flight(this) {
            let exception = Exception::type_error("Cannot close a stream that is already closed or errored");
            return Ok(StoredPromise::create_rejected_with_exception(cx.vm(), cx.realm(), exception).load(cx));
        }

        // 3. Return ! WritableStreamClose(this).
        Ok(writable_stream_close(cx, this).load(cx))
    }

    // https://streams.spec.whatwg.org/#ws-get-writer
    pub(crate) fn get_writer(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<WritableStreamDefaultWriter>> {
        // 1. Return ? AcquireWritableStreamDefaultWriter(this).
        acquire_writable_stream_default_writer(cx, self.this())
    }
}

impl Transferable for WritableStream {
    fn detached(&self) -> &Cell<bool> {
        &self.detached
    }

    // https://streams.spec.whatwg.org/#ref-for-transfer-steps①
    fn transfer_steps(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        data_holder: &mut TransferDataWriter,
    ) -> WebIdlResult<()> {
        let this = *this;
        with_temporary_execution_context_and_callbacks(cx.realm(), || {
            // 1. If ! IsWritableStreamLocked(value) is true, throw a "DataCloneError" DOMException.
            if is_writable_stream_locked(this) {
                return Err(Exception::Dom(
                    "DataCloneError",
                    Utf16String::from_ascii(b"Cannot transfer locked WritableStream"),
                ));
            }

            // 2. Let port1 be a new MessagePort in the current Realm.
            // 3. Let port2 be a new MessagePort in the current Realm.
            // 4. Entangle port1 and port2.
            let (port1, port2) = cx.with_brand(|cx| create_entangled_ports(cx));

            // 5. Let readable be a new ReadableStream in the current Realm.
            let readable = allocate(cx.vm(), |_| ReadableStream::new(cx.realm()));

            // 6. Perform ! SetUpCrossRealmTransformReadable(readable, port1).
            cx.with_brand(|cx| set_up_cross_realm_transform_readable(cx, readable, port1));

            // 7. Let promise be ! ReadableStreamPipeTo(readable, value, false, false, false).
            let promise = cx.with_brand(|cx| readable_stream_pipe_to(cx, readable, this, false, false, false, None));

            // 8. Set promise.[[PromiseIsHandled]] to true.
            promise.mark_as_handled(cx.vm());

            // 9. Set dataHolder.[[port]] to ! StructuredSerializeWithTransfer(port2, « port2 »).
            cx.with_brand(|cx| serialize_message_port(cx, data_holder, port2));
            Ok(())
        })
    }

    // https://streams.spec.whatwg.org/#ref-for-transfer-receiving-steps①
    fn transfer_receiving_steps(
        cx: &BrandedCallContext<'_>,
        data_holder: &mut TransferDataReader,
    ) -> WebIdlResult<Ref<Self>> {
        with_temporary_execution_context_and_callbacks(cx.realm(), || {
            let value = Self::allocate(cx.vm(), cx.realm());

            // 1. Let deserializedRecord be ! StructuredDeserializeWithTransfer(dataHolder.[[port]], the current
            //    Realm).
            // 2. Let port be deserializedRecord.[[Deserialized]].
            let port = cx.with_brand(|cx| deserialize_message_port(cx, data_holder));

            // 3. Perform ! SetUpCrossRealmTransformWritable(value, port).
            cx.with_brand(|cx| set_up_cross_realm_transform_writable(cx, value, port));
            Ok(value)
        })
    }
}

// https://streams.spec.whatwg.org/#acquire-writable-stream-default-writer
pub(crate) fn acquire_writable_stream_default_writer(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
) -> WebIdlResult<Ref<WritableStreamDefaultWriter>> {
    // 1. Let writer be a new WritableStreamDefaultWriter.
    let writer = allocate(cx.vm(), |_| WritableStreamDefaultWriter::new());

    // 2. Perform ? SetUpWritableStreamDefaultWriter(writer, stream).
    set_up_writable_stream_default_writer(cx, writer, stream)?;

    // 3. Return writer.
    Ok(writer)
}

// https://streams.spec.whatwg.org/#create-writable-stream
#[allow(clippy::too_many_arguments, reason = "the abstract operation takes these arguments")]
pub(crate) fn create_writable_stream(
    cx: &BrandedCallContext<'_>,
    start_algorithm: StartAlgorithm,
    write_algorithm: WriteAlgorithm,
    close_algorithm: CloseAlgorithm,
    abort_algorithm: AbortAlgorithm,
    high_water_mark: f64,
    size_algorithm: SizeAlgorithm,
) -> WebIdlResult<Ref<WritableStream>> {
    // 1. Assert: ! IsNonNegativeNumber(highWaterMark) is true.
    assert!(is_non_negative_number(Value::from_f64(high_water_mark)));

    // 2. Let stream be a new WritableStream.
    let stream = WritableStream::allocate(cx.vm(), cx.realm());

    // 3. Perform ! InitializeWritableStream(stream).
    initialize_writable_stream(cx.vm(), stream);

    // 4. Let controller be a new WritableStreamDefaultController.
    let controller = allocate(cx.vm(), WritableStreamDefaultController::new);

    // 5. Perform ? SetUpWritableStreamDefaultController(stream, controller, startAlgorithm, writeAlgorithm,
    //    closeAlgorithm, abortAlgorithm, highWaterMark, sizeAlgorithm).
    set_up_writable_stream_default_controller(
        cx,
        stream,
        controller,
        start_algorithm,
        write_algorithm,
        close_algorithm,
        abort_algorithm,
        high_water_mark,
        size_algorithm,
    )?;

    // 6. Return stream.
    Ok(stream)
}

// https://streams.spec.whatwg.org/#initialize-writable-stream
pub(crate) fn initialize_writable_stream(vm: &Vm, stream: Ref<WritableStream>) {
    // 1. Set stream.[[state]] to "writable".
    stream.state.set(WritableStreamState::Writable);

    // 2. Set stream.[[storedError]], stream.[[writer]], stream.[[controller]], stream.[[inFlightWriteRequest]],
    //    stream.[[closeRequest]], stream.[[inFlightCloseRequest]], and stream.[[pendingAbortRequest]] to undefined.
    stream.stored_error.set(StoredValue::UNDEFINED);
    stream.writer.set(None);
    stream.controller.set(None);
    stream.in_flight_write_request.set(None);
    stream.close_request.set(None);
    stream.in_flight_close_request.set(None);
    stream.pending_abort_request.set(None);

    // 3. Set stream.[[writeRequests]] to a new empty list.
    stream.write_requests.borrow_mut(vm).clear();

    // 4. Set stream.[[backpressure]] to false.
    stream.backpressure.set(false);
}

// https://streams.spec.whatwg.org/#is-writable-stream-locked
pub(crate) fn is_writable_stream_locked(stream: Ref<WritableStream>) -> bool {
    // 1. If stream.[[writer]] is undefined, return false.
    // 2. Return true.
    stream.writer().is_some()
}

// https://streams.spec.whatwg.org/#set-up-writable-stream-default-writer
pub(crate) fn set_up_writable_stream_default_writer(
    cx: &BrandedCallContext<'_>,
    writer: Ref<WritableStreamDefaultWriter>,
    stream: Ref<WritableStream>,
) -> WebIdlResult<()> {
    let vm = cx.vm();
    let realm = cx.realm();

    // 1. If ! IsWritableStreamLocked(stream) is true, throw a TypeError exception.
    if is_writable_stream_locked(stream) {
        return Err(Exception::type_error("Stream is locked"));
    }

    // 2. Set writer.[[stream]] to stream.
    writer.set_stream(Some(stream));

    // 3. Set stream.[[writer]] to writer.
    stream.set_writer(Some(writer));

    // 4. Let state be stream.[[state]].
    let state = stream.state();

    match state {
        // 5. If state is "writable",
        WritableStreamState::Writable => {
            // 1. If ! WritableStreamCloseQueuedOrInFlight(stream) is false and stream.[[backpressure]] is true, set
            //    writer.[[readyPromise]] to a new promise.
            if !writable_stream_close_queued_or_in_flight(stream) && stream.backpressure.get() {
                writer.set_ready_promise(StoredPromise::create(vm, realm));
            }
            // 2. Otherwise, set writer.[[readyPromise]] to a promise resolved with undefined.
            else {
                writer.set_ready_promise(StoredPromise::create_resolved(vm, realm, world::Value::UNDEFINED));
            }

            // 3. Set writer.[[closedPromise]] to a new promise.
            writer.set_closed_promise(StoredPromise::create(vm, realm));
        }
        // 6. Otherwise, if state is "erroring",
        WritableStreamState::Erroring => {
            // 1. Set writer.[[readyPromise]] to a promise rejected with stream.[[storedError]].
            let ready_promise = StoredPromise::create_rejected(vm, realm, stream.stored_error());
            writer.set_ready_promise(ready_promise);

            // 2. Set writer.[[readyPromise]].[[PromiseIsHandled]] to true.
            ready_promise.mark_as_handled(vm);

            // 3. Set writer.[[closedPromise]] to a new promise.
            writer.set_closed_promise(StoredPromise::create(vm, realm));
        }
        // 7. Otherwise, if state is "closed",
        WritableStreamState::Closed => {
            // 1. Set writer.[[readyPromise]] to a promise resolved with undefined.
            writer.set_ready_promise(StoredPromise::create_resolved(vm, realm, world::Value::UNDEFINED));

            // 2. Set writer.[[closedPromise]] to a promise resolved with undefined.
            writer.set_closed_promise(StoredPromise::create_resolved(vm, realm, world::Value::UNDEFINED));
        }
        // 8. Otherwise,
        WritableStreamState::Errored => {
            // 1. Assert: state is "errored".

            // 2. Let storedError be stream.[[storedError]].
            let stored_error = stream.stored_error();

            // 3. Set writer.[[readyPromise]] to a promise rejected with storedError.
            let ready_promise = StoredPromise::create_rejected(vm, realm, stored_error);
            writer.set_ready_promise(ready_promise);

            // 4. Set writer.[[readyPromise]].[[PromiseIsHandled]] to true.
            ready_promise.mark_as_handled(vm);

            // 5. Set writer.[[closedPromise]] to a promise rejected with storedError.
            let closed_promise = StoredPromise::create_rejected(vm, realm, stored_error);
            writer.set_closed_promise(closed_promise);

            // 6. Set writer.[[closedPromise]].[[PromiseIsHandled]] to true.
            closed_promise.mark_as_handled(vm);
        }
    }
    Ok(())
}

// https://streams.spec.whatwg.org/#writable-stream-abort
pub(crate) fn writable_stream_abort(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
    reason: Value,
) -> StoredPromise {
    let vm = cx.vm();
    let realm = cx.realm();
    let mut reason = reason;

    // 1. If stream.[[state]] is "closed" or "errored", return a promise resolved with undefined.
    if matches!(
        stream.state(),
        WritableStreamState::Closed | WritableStreamState::Errored
    ) {
        return StoredPromise::create_resolved(vm, realm, world::Value::UNDEFINED);
    }

    // 2. Signal abort on stream.[[controller]].[[abortController]] with reason.
    let controller = stream.controller().expect("a stream that is set up has a controller");
    controller.abort_signal().signal_abort(vm, Some(reason), realm);

    // 3. Let state be stream.[[state]].
    let state = stream.state();

    // 4. If state is "closed" or "errored", return a promise resolved with undefined.
    if state == WritableStreamState::Closed || state == WritableStreamState::Errored {
        return StoredPromise::create_resolved(vm, realm, world::Value::UNDEFINED);
    }

    // 5. If stream.[[pendingAbortRequest]] is not undefined, return stream.[[pendingAbortRequest]]'s promise.
    if let Some(pending_abort_request) = stream.pending_abort_request.get() {
        return pending_abort_request.promise;
    }

    // 6. Assert: state is "writable" or "erroring".
    assert!(state == WritableStreamState::Writable || state == WritableStreamState::Erroring);

    // 7. Let wasAlreadyErroring be false.
    let mut was_already_erroring = false;

    // 8. If state is "erroring",
    if state == WritableStreamState::Erroring {
        // 1. Set wasAlreadyErroring to true.
        was_already_erroring = true;

        // 2. Set reason to undefined.
        reason = Value::UNDEFINED;
    }

    // 9. Let promise be a new promise.
    let promise = StoredPromise::create(vm, realm);

    // 10. Set stream.[[pendingAbortRequest]] to a new pending abort request whose promise is promise, reason is reason,
    //     and was already erroring is wasAlreadyErroring.
    stream.pending_abort_request.set(Some(PendingAbortRequest {
        promise,
        reason: reason.into(),
        was_already_erroring,
    }));

    // 11. If wasAlreadyErroring is false, perform ! WritableStreamStartErroring(stream, reason).
    if !was_already_erroring {
        writable_stream_start_erroring(cx, stream, reason);
    }

    // 12. Return promise.
    promise
}

// https://streams.spec.whatwg.org/#writable-stream-close
pub(crate) fn writable_stream_close(cx: &BrandedCallContext<'_>, stream: Ref<WritableStream>) -> StoredPromise {
    let vm = cx.vm();
    let realm = cx.realm();

    // 1. Let state be stream.[[state]].
    let state = stream.state();

    // 2. If state is "closed" or "errored", return a promise rejected with a TypeError exception.
    if state == WritableStreamState::Closed || state == WritableStreamState::Errored {
        let message = if state == WritableStreamState::Closed {
            "Cannot close a closed stream"
        } else {
            "Cannot close an errored stream"
        };
        let exception = Exception::type_error(message);

        return StoredPromise::create_rejected_with_exception(vm, realm, exception);
    }

    // 3. Assert: state is "writable" or "erroring".
    assert!(state == WritableStreamState::Writable || state == WritableStreamState::Erroring);

    // 4. Assert: ! WritableStreamCloseQueuedOrInFlight(stream) is false.
    assert!(!writable_stream_close_queued_or_in_flight(stream));

    // 5. Let promise be a new promise.
    let promise = StoredPromise::create(vm, realm);

    // 6. Set stream.[[closeRequest]] to promise.
    stream.close_request.set(Some(promise));

    // 7. Let writer be stream.[[writer]].
    let writer = stream.writer();

    // 8. If writer is not undefined, and stream.[[backpressure]] is true, and state is "writable", resolve
    //    writer.[[readyPromise]] with undefined.
    if let Some(writer) = writer
        && stream.backpressure.get()
        && state == WritableStreamState::Writable
    {
        let ready_promise = writer
            .ready_promise()
            .expect("a writer that is set up has a ready promise");
        ready_promise.resolve(vm, world::Value::UNDEFINED);
    }

    // 9. Perform ! WritableStreamDefaultControllerClose(stream.[[controller]]).
    let controller = stream.controller().expect("a stream that is set up has a controller");
    writable_stream_default_controller_close(cx, controller);

    // 10. Return promise.
    promise
}

// https://streams.spec.whatwg.org/#writable-stream-add-write-request
pub(crate) fn writable_stream_add_write_request(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
) -> StoredPromise {
    // 1. Assert: ! IsWritableStreamLocked(stream) is true.
    assert!(is_writable_stream_locked(stream));

    // 2. Assert: stream.[[state]] is "writable".
    assert!(stream.state() == WritableStreamState::Writable);

    // 3. Let promise be a new promise.
    let promise = StoredPromise::create(cx.vm(), cx.realm());

    // 4. Append promise to stream.[[writeRequests]].
    stream.write_requests.borrow_mut(cx.vm()).push_back(promise);

    // 5. Return promise.
    promise
}

// https://streams.spec.whatwg.org/#writable-stream-close-queued-or-in-flight
pub(crate) fn writable_stream_close_queued_or_in_flight(stream: Ref<WritableStream>) -> bool {
    // 1. If stream.[[closeRequest]] is undefined and stream.[[inFlightCloseRequest]] is undefined, return false.
    // 2. Return true.
    stream.close_request.get().is_some() || stream.in_flight_close_request.get().is_some()
}

// https://streams.spec.whatwg.org/#writable-stream-deal-with-rejection
pub(crate) fn writable_stream_deal_with_rejection(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
    error: Value,
) {
    // 1. Let state be stream.[[state]].
    let state = stream.state();

    // 2. If state is "writable",
    if state == WritableStreamState::Writable {
        // 1. Perform ! WritableStreamStartErroring(stream, error).
        writable_stream_start_erroring(cx, stream, error);

        // 2. Return.
        return;
    }

    // 3. Assert: state is "erroring".
    assert!(state == WritableStreamState::Erroring);

    // 4. Perform ! WritableStreamFinishErroring(stream).
    writable_stream_finish_erroring(cx, stream);
}

// https://streams.spec.whatwg.org/#writable-stream-finish-erroring
pub(crate) fn writable_stream_finish_erroring(cx: &BrandedCallContext<'_>, stream: Ref<WritableStream>) {
    let vm = cx.vm();

    // 1. Assert: stream.[[state]] is "erroring".
    assert!(stream.state() == WritableStreamState::Erroring);

    // 2. Assert: ! WritableStreamHasOperationMarkedInFlight(stream) is false.
    assert!(!writable_stream_has_operation_marked_in_flight(stream));

    // 3. Set stream.[[state]] to "errored".
    stream.state.set(WritableStreamState::Errored);

    // 4. Perform ! stream.[[controller]].[[ErrorSteps]]().
    let controller = stream.controller().expect("a stream that is set up has a controller");
    WritableStreamDefaultController::error_steps(vm, controller);

    // 5. Let storedError be stream.[[storedError]].
    let stored_error = stream.stored_error();

    // 6. For each writeRequest of stream.[[writeRequests]]:
    // 7. Set stream.[[writeRequests]] to an empty list.
    let write_requests = stream.take_write_requests(vm);
    for index in 0..write_requests.len() {
        // 1. Reject writeRequest with storedError.
        write_requests
            .get(index)
            .expect("the index is in bounds")
            .reject(vm, stored_error);
    }

    // 8. If stream.[[pendingAbortRequest]] is undefined,
    if stream.pending_abort_request.get().is_none() {
        // 1. Perform ! WritableStreamRejectCloseAndClosedPromiseIfNeeded(stream).
        writable_stream_reject_close_and_closed_promise_if_needed(cx, stream);

        // 2. Return.
        return;
    }

    // 9. Let abortRequest be stream.[[pendingAbortRequest]].
    // 10. Set stream.[[pendingAbortRequest]] to undefined.
    let abort_request = stream
        .pending_abort_request
        .take()
        .expect("the stream has a pending abort request");

    // 11. If abortRequest’s was already erroring is true,
    if abort_request.was_already_erroring {
        // 1. Reject abortRequest’s promise with storedError.
        abort_request.promise.reject(vm, stored_error);

        // 2. Perform ! WritableStreamRejectCloseAndClosedPromiseIfNeeded(stream).
        writable_stream_reject_close_and_closed_promise_if_needed(cx, stream);

        // 3. Return.
        return;
    }

    // 12. Let promise be ! stream.[[controller]].[[AbortSteps]](abortRequest’s reason).
    let promise = WritableStreamDefaultController::abort_steps(controller, cx, abort_request.reason.raw());

    promise.react(
        vm,
        (stream, abort_request.promise),
        // 13. Upon fulfillment of promise,
        Some(|cx, (stream, abort_promise), _| {
            // 1. Resolve abortRequest’s promise with undefined.
            abort_promise.resolve(cx.vm(), world::Value::UNDEFINED);

            // 2. Perform ! WritableStreamRejectCloseAndClosedPromiseIfNeeded(stream).
            writable_stream_reject_close_and_closed_promise_if_needed(cx, stream);

            Ok(world::Value::UNDEFINED)
        }),
        // 14. Upon rejection of promise with reason reason,
        Some(|cx, (stream, abort_promise), reason| {
            // 1. Reject abortRequest’s promise with reason.
            abort_promise.reject(cx.vm(), reason);

            // 2. Perform ! WritableStreamRejectCloseAndClosedPromiseIfNeeded(stream).
            writable_stream_reject_close_and_closed_promise_if_needed(cx, stream);

            Ok(world::Value::UNDEFINED)
        }),
    );
}

// https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-close
pub(crate) fn writable_stream_finish_in_flight_close(cx: &BrandedCallContext<'_>, stream: Ref<WritableStream>) {
    let vm = cx.vm();

    // 1. Assert: stream.[[inFlightCloseRequest]] is not undefined.
    // 2. Resolve stream.[[inFlightCloseRequest]] with undefined.
    // 3. Set stream.[[inFlightCloseRequest]] to undefined.
    let in_flight_close_request = stream
        .in_flight_close_request
        .take()
        .expect("a stream finishes an in-flight close request");
    in_flight_close_request.resolve(vm, world::Value::UNDEFINED);

    // 4. Let state be stream.[[state]].
    let state = stream.state();

    // 5. Assert: stream.[[state]] is "writable" or "erroring".
    assert!(state == WritableStreamState::Writable || state == WritableStreamState::Erroring);

    // 6. If state is "erroring",
    if state == WritableStreamState::Erroring {
        // 1. Set stream.[[storedError]] to undefined.
        stream.stored_error.set(StoredValue::UNDEFINED);

        // 2. If stream.[[pendingAbortRequest]] is not undefined,
        // 1. Resolve stream.[[pendingAbortRequest]]'s promise with undefined.
        // 2. Set stream.[[pendingAbortRequest]] to undefined.
        if let Some(pending_abort_request) = stream.pending_abort_request.take() {
            pending_abort_request.promise.resolve(vm, world::Value::UNDEFINED);
        }
    }

    // 7. Set stream.[[state]] to "closed".
    stream.state.set(WritableStreamState::Closed);

    // 8. Let writer be stream.[[writer]].
    // 9. If writer is not undefined, resolve writer.[[closedPromise]] with undefined.
    if let Some(writer) = stream.writer() {
        let closed_promise = writer
            .closed_promise()
            .expect("a writer that is set up has a closed promise");
        closed_promise.resolve(vm, world::Value::UNDEFINED);
    }

    // 10. Assert: stream.[[pendingAbortRequest]] is undefined.
    assert!(stream.pending_abort_request.get().is_none());

    // 11. Assert: stream.[[storedError]] is undefined.
    assert!(stream.stored_error().is_undefined());
}

// https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-close-with-error
pub(crate) fn writable_stream_finish_in_flight_close_with_error(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
    error: Value,
) {
    let vm = cx.vm();

    // 1. Assert: stream.[[inFlightCloseRequest]] is not undefined.
    // 2. Reject stream.[[inFlightCloseRequest]] with error.
    // 3. Set stream.[[inFlightCloseRequest]] to undefined.
    let in_flight_close_request = stream
        .in_flight_close_request
        .take()
        .expect("a stream finishes an in-flight close request");
    in_flight_close_request.reject(vm, error);

    // 4. Assert: stream.[[state]] is "writable" or "erroring".
    assert!(matches!(
        stream.state(),
        WritableStreamState::Writable | WritableStreamState::Erroring
    ));

    // 5. If stream.[[pendingAbortRequest]] is not undefined,
    // 1. Reject stream.[[pendingAbortRequest]]'s promise with error.
    // 2. Set stream.[[pendingAbortRequest]] to undefined.
    if let Some(pending_abort_request) = stream.pending_abort_request.take() {
        pending_abort_request.promise.reject(vm, error);
    }

    // 6. Perform ! WritableStreamDealWithRejection(stream, error).
    writable_stream_deal_with_rejection(cx, stream, error);
}

// https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-write
pub(crate) fn writable_stream_finish_in_flight_write(cx: &BrandedCallContext<'_>, stream: Ref<WritableStream>) {
    // 1. Assert: stream.[[inFlightWriteRequest]] is not undefined.
    // 2. Resolve stream.[[inFlightWriteRequest]] with undefined.
    // 3. Set stream.[[inFlightWriteRequest]] to undefined.
    let in_flight_write_request = stream
        .in_flight_write_request
        .take()
        .expect("a stream finishes an in-flight write request");
    in_flight_write_request.resolve(cx.vm(), world::Value::UNDEFINED);
}

// https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-write-with-error
pub(crate) fn writable_stream_finish_in_flight_write_with_error(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
    error: Value,
) {
    // 1. Assert: stream.[[inFlightWriteRequest]] is not undefined.
    // 2. Reject stream.[[inFlightWriteRequest]] with error.
    // 3. Set stream.[[inFlightWriteRequest]] to undefined.
    let in_flight_write_request = stream
        .in_flight_write_request
        .take()
        .expect("a stream finishes an in-flight write request");
    in_flight_write_request.reject(cx.vm(), error);

    // 4. Assert: stream.[[state]] is "writable" or "erroring".
    assert!(matches!(
        stream.state(),
        WritableStreamState::Writable | WritableStreamState::Erroring
    ));

    // 5. Perform ! WritableStreamDealWithRejection(stream, error).
    writable_stream_deal_with_rejection(cx, stream, error);
}

// https://streams.spec.whatwg.org/#writable-stream-has-operation-marked-in-flight
pub(crate) fn writable_stream_has_operation_marked_in_flight(stream: Ref<WritableStream>) -> bool {
    // 1. If stream.[[inFlightWriteRequest]] is undefined and stream.[[inFlightCloseRequest]] is undefined, return
    //    false.
    // 2. Return true.
    stream.in_flight_write_request.get().is_some() || stream.in_flight_close_request.get().is_some()
}

// https://streams.spec.whatwg.org/#writable-stream-mark-close-request-in-flight
pub(crate) fn writable_stream_mark_close_request_in_flight(stream: Ref<WritableStream>) {
    // 1. Assert: stream.[[inFlightCloseRequest]] is undefined.
    assert!(stream.in_flight_close_request.get().is_none());

    // 2. Assert: stream.[[closeRequest]] is not undefined.
    // 3. Set stream.[[inFlightCloseRequest]] to stream.[[closeRequest]].
    // 4. Set stream.[[closeRequest]] to undefined.
    let close_request = stream
        .close_request
        .take()
        .expect("a stream has a close request to mark in flight");
    stream.in_flight_close_request.set(Some(close_request));
}

// https://streams.spec.whatwg.org/#writable-stream-mark-first-write-request-in-flight
pub(crate) fn writable_stream_mark_first_write_request_in_flight(vm: &Vm, stream: Ref<WritableStream>) {
    // 1. Assert: stream.[[inFlightWriteRequest]] is undefined.
    assert!(stream.in_flight_write_request.get().is_none());

    // 2. Assert: stream.[[writeRequests]] is not empty.
    // 3. Let writeRequest be stream.[[writeRequests]][0].
    // 4. Remove writeRequest from stream.[[writeRequests]].
    let write_request = stream
        .write_requests
        .borrow_mut(vm)
        .pop_front()
        .expect("a stream has a write request to mark in flight");

    // 5. Set stream.[[inFlightWriteRequest]] to writeRequest.
    stream.in_flight_write_request.set(Some(write_request));
}

// https://streams.spec.whatwg.org/#writable-stream-reject-close-and-closed-promise-if-needed
pub(crate) fn writable_stream_reject_close_and_closed_promise_if_needed(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
) {
    let vm = cx.vm();

    // 1. Assert: stream.[[state]] is "errored".
    assert!(stream.state() == WritableStreamState::Errored);

    // 2. If stream.[[closeRequest]] is not undefined,
    if let Some(close_request) = stream.close_request.get() {
        // 1. Assert: stream.[[inFlightCloseRequest]] is undefined.
        assert!(stream.in_flight_close_request.get().is_none());

        // 2. Reject stream.[[closeRequest]] with stream.[[storedError]].
        close_request.reject(vm, stream.stored_error());

        // 3. Set stream.[[closeRequest]] to undefined.
        stream.close_request.set(None);
    }

    // 3. Let writer be stream.[[writer]].
    // 4. If writer is not undefined,
    if let Some(writer) = stream.writer() {
        let closed_promise = writer
            .closed_promise()
            .expect("a writer that is set up has a closed promise");

        // 1. Reject writer.[[closedPromise]] with stream.[[storedError]].
        closed_promise.reject(vm, stream.stored_error());

        // 2. Set writer.[[closedPromise]].[[PromiseIsHandled]] to true.
        closed_promise.mark_as_handled(vm);
    }
}

// https://streams.spec.whatwg.org/#writable-stream-start-erroring
pub(crate) fn writable_stream_start_erroring(cx: &BrandedCallContext<'_>, stream: Ref<WritableStream>, reason: Value) {
    // 1. Assert: stream.[[storedError]] is undefined.
    assert!(stream.stored_error().is_undefined());

    // 2. Assert: stream.[[state]] is "writable".
    assert!(stream.state() == WritableStreamState::Writable);

    // 3. Let controller be stream.[[controller]].
    // 4. Assert: controller is not undefined.
    let controller = stream
        .controller()
        .expect("a stream that starts erroring has a controller");

    // 5. Set stream.[[state]] to "erroring".
    stream.state.set(WritableStreamState::Erroring);

    // 6. Set stream.[[storedError]] to reason.
    stream.stored_error.set(reason.into());

    // 7. Let writer be stream.[[writer]].
    // 8. If writer is not undefined, perform ! WritableStreamDefaultWriterEnsureReadyPromiseRejected(writer, reason).
    if let Some(writer) = stream.writer() {
        writable_stream_default_writer_ensure_ready_promise_rejected(cx.vm(), writer, reason);
    }

    // 9. If ! WritableStreamHasOperationMarkedInFlight(stream) is false and controller.[[started]] is true,
    //    perform ! WritableStreamFinishErroring(stream).
    if !writable_stream_has_operation_marked_in_flight(stream) && controller.started() {
        writable_stream_finish_erroring(cx, stream);
    }
}

// https://streams.spec.whatwg.org/#writable-stream-update-backpressure
pub(crate) fn writable_stream_update_backpressure(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
    backpressure: bool,
) {
    let vm = cx.vm();

    // 1. Assert: stream.[[state]] is "writable".
    assert!(stream.state() == WritableStreamState::Writable);

    // 2. Assert: ! WritableStreamCloseQueuedOrInFlight(stream) is false.
    assert!(!writable_stream_close_queued_or_in_flight(stream));

    // 3. Let writer be stream.[[writer]].
    // 4. If writer is not undefined and backpressure is not stream.[[backpressure]],
    if let Some(writer) = stream.writer()
        && backpressure != stream.backpressure.get()
    {
        let realm = writer.ready_promise_realm();

        // 1. If backpressure is true, set writer.[[readyPromise]] to a new promise.
        if backpressure {
            writer.set_ready_promise(StoredPromise::create(vm, realm));
        }
        // 2. Otherwise,
        else {
            // 1. Assert: backpressure is false.

            // 2. Resolve writer.[[readyPromise]] with undefined.
            let ready_promise = writer
                .ready_promise()
                .expect("a writer that is set up has a ready promise");
            ready_promise.resolve(vm, world::Value::UNDEFINED);
        }
    }

    // 5. Set stream.[[backpressure]] to backpressure.
    stream.backpressure.set(backpressure);
}
