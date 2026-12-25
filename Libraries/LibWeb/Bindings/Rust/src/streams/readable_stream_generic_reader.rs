/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ReadableStreamGenericReader, https://streams.spec.whatwg.org/#generic-reader-mixin, and the abstract operations of
//! readers, https://streams.spec.whatwg.org/#rs-reader-abstract-ops

use libjs_rust::api::{Gc, Realm, RecordedCell, Trace, Value, Vm};

use crate::bindings::interface::{Ref, with_temporary_execution_context};
use crate::bindings::promise::exception_value;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::streams::readable_byte_stream_controller::ReadableByteStreamController;
use crate::streams::readable_stream::{
    ReadableStream, ReadableStreamReader, ReadableStreamState, readable_stream_cancel,
};
use crate::streams::readable_stream_default_controller::ReadableStreamDefaultController;
use crate::streams::underlying_source::ReadableStreamController;

/// What a ReadableStreamDefaultReader and a ReadableStreamBYOBReader both are,
/// https://streams.spec.whatwg.org/#readablestreamgenericreader
#[derive(Default, Trace)]
pub(crate) struct ReadableStreamGenericReader {
    // https://streams.spec.whatwg.org/#readablestreamgenericreader-closedpromise
    closed_promise: RecordedCell<Option<StoredPromise>>,
    // https://streams.spec.whatwg.org/#readablestreamgenericreader-stream
    stream: RecordedCell<Option<Ref<ReadableStream>>>,
}

impl ReadableStreamGenericReader {
    pub(crate) fn closed_promise(&self) -> Option<StoredPromise> {
        self.closed_promise.get()
    }

    pub(crate) fn set_closed_promise(&self, promise: StoredPromise) {
        self.closed_promise.set(Some(promise));
    }

    pub(crate) fn stream(&self) -> Option<Ref<ReadableStream>> {
        self.stream.get()
    }

    pub(crate) fn set_stream(&self, stream: Option<Ref<ReadableStream>>) {
        self.stream.set(stream);
    }

    /// The realm of the reader's [[closedPromise]], which the promises and the exceptions of the reader are created
    /// in, as LibWeb's C++ creates them.
    pub(crate) fn closed_promise_realm(&self) -> Gc<Realm> {
        self.closed_promise()
            .expect("a reader that is set up has a closed promise")
            .realm()
    }

    /// Runs the steps with a context of the realm of the reader's [[closedPromise]].
    pub(crate) fn with_context<R>(&self, vm: &Vm, steps: impl for<'w> FnOnce(&BrandedCallContext<'w>) -> R) -> R {
        with_call_context(vm, self.closed_promise_realm(), steps)
    }

    /// Runs the steps of a read() method of the reader with the realm of its [[closedPromise]] as the current realm.
    /// That is the realm that the reader's other steps use as its realm, see context().
    /// INTEROP: When a chunk is already queued, the steps resolve the read promise right away, with a result object
    ///          that is created in the current realm. When read() comes from another realm, other engines create that
    ///          object in the reader's realm, as they run the method in the realm of its receiver.
    pub(crate) fn run_read_steps_in_reader_realm<R>(&self, vm: &Vm, steps: impl FnOnce() -> R) -> R {
        let realm = self.closed_promise_realm();
        if vm.current_realm() == Some(realm) {
            return steps();
        }
        with_temporary_execution_context(realm, steps)
    }

    // https://streams.spec.whatwg.org/#generic-reader-closed
    pub(crate) fn closed(&self) -> WebIdlResult<StoredPromise> {
        // 1. Return this.[[closedPromise]].
        Ok(self
            .closed_promise()
            .expect("a reader that is set up has a closed promise"))
    }

    // https://streams.spec.whatwg.org/#generic-reader-cancel
    pub(crate) fn cancel(vm: &Vm, reader: ReadableStreamReader, reason: Option<Value>) -> StoredPromise {
        // 1. If this.[[stream]] is undefined, return a promise rejected with a TypeError exception.
        if reader.generic().stream().is_none() {
            let exception = Exception::type_error("No stream present to cancel");
            let realm = reader.generic().closed_promise_realm();
            return StoredPromise::create_rejected_with_exception(vm, realm, exception);
        }

        // 2. Return ! ReadableStreamReaderGenericCancel(this, reason).
        readable_stream_reader_generic_cancel(vm, reader, reason.unwrap_or(Value::UNDEFINED))
    }
}

// https://streams.spec.whatwg.org/#readable-stream-reader-generic-cancel
pub(crate) fn readable_stream_reader_generic_cancel(
    vm: &Vm,
    reader: ReadableStreamReader,
    reason: Value,
) -> StoredPromise {
    // 1. Let stream be reader.[[stream]].
    // 2. Assert: stream is not undefined.
    let stream = reader.generic().stream().expect("a reader that cancels has a stream");

    // 3. Return ! ReadableStreamCancel(stream, reason).
    reader
        .generic()
        .with_context(vm, |cx| readable_stream_cancel(cx, stream, reason))
}

// https://streams.spec.whatwg.org/#readable-stream-reader-generic-initialize
pub(crate) fn readable_stream_reader_generic_initialize(
    cx: &BrandedCallContext<'_>,
    reader: ReadableStreamReader,
    stream: Ref<ReadableStream>,
) {
    let vm = cx.vm();
    let generic = reader.generic();

    // 1. Set reader.[[stream]] to stream.
    generic.set_stream(Some(stream));

    // 2. Set stream.[[reader]] to reader.
    stream.set_reader(Some(reader));

    match stream.state() {
        // 3. If stream.[[state]] is "readable",
        ReadableStreamState::Readable => {
            // 1. Set reader.[[closedPromise]] to a new promise.
            generic.set_closed_promise(StoredPromise::create(vm, cx.realm()));
        }
        // 4. Otherwise, if stream.[[state]] is "closed",
        ReadableStreamState::Closed => {
            // 1. Set reader.[[closedPromise]] to a promise resolved with undefined.
            generic.set_closed_promise(StoredPromise::create_resolved(vm, cx.realm(), world::Value::UNDEFINED));
        }
        // 5. Otherwise,
        ReadableStreamState::Errored => {
            // 1. Assert: stream.[[state]] is "errored".
            // 2. Set reader.[[closedPromise]] to a promise rejected with stream.[[storedError]].
            let closed_promise = StoredPromise::create_rejected(vm, cx.realm(), stream.stored_error());
            generic.set_closed_promise(closed_promise);

            // 3. Set reader.[[closedPromise]].[[PromiseIsHandled]] to true.
            closed_promise.mark_as_handled(vm);
        }
    }
}

// https://streams.spec.whatwg.org/#readable-stream-reader-generic-release
pub(crate) fn readable_stream_reader_generic_release(vm: &Vm, reader: ReadableStreamReader) {
    let generic = reader.generic();

    // 1. Let stream be reader.[[stream]].
    // 2. Assert: stream is not undefined.
    let stream = generic.stream().expect("a reader that is released has a stream");

    // 3. Assert: stream.[[reader]] is reader.
    assert!(stream.reader() == Some(reader));

    let realm = generic.closed_promise_realm();
    let exception = exception_value(vm, realm, Exception::type_error("Reader has been released"));

    // 4. If stream.[[state]] is "readable", reject reader.[[closedPromise]] with a TypeError exception.
    if stream.state() == ReadableStreamState::Readable {
        generic
            .closed_promise()
            .expect("a reader of a stream has a closed promise")
            .reject(vm, exception);
    }
    // 5. Otherwise, set reader.[[closedPromise]] to a promise rejected with a TypeError exception.
    else {
        generic.set_closed_promise(StoredPromise::create_rejected(vm, realm, exception));
    }

    // 6. Set reader.[[closedPromise]].[[PromiseIsHandled]] to true.
    generic
        .closed_promise()
        .expect("a reader of a stream has a closed promise")
        .mark_as_handled(vm);

    // 7. Perform ! stream.[[controller]].[[ReleaseSteps]]().
    match stream.controller().expect("a stream that is set up has a controller") {
        ReadableStreamController::ReadableStreamDefaultController(controller) => {
            ReadableStreamDefaultController::release_steps(controller);
        }
        ReadableStreamController::ReadableByteStreamController(controller) => {
            ReadableByteStreamController::release_steps(vm, controller);
        }
    }

    // 8. Set stream.[[reader]] to undefined.
    stream.set_reader(None);

    // 9. Set reader.[[stream]] to undefined.
    generic.set_stream(None);
}
