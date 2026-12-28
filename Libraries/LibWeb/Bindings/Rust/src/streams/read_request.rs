/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Read requests, https://streams.spec.whatwg.org/#read-request, and read-into requests,
//! https://streams.spec.whatwg.org/#read-into-request: one variant for each place that defines one, holding what its
//! steps refer to. The steps of a variant are next to the algorithm that defines them.

use libjs_rust::api::{EmbedderCell, Gc, Trace, Value, Vm};

use crate::bindings::interface::Ref;
use crate::bindings::world::{IteratorResult, StoredPromise};
use crate::fetch::body::IncrementalRead;
use crate::fetch::fetching::ResponseBodyForwarding;
use crate::streams::cpp::CppReadRequest;
use crate::streams::readable_stream::async_iterator_read_request_steps;
use crate::streams::readable_stream_default_reader::{ReadLoop, ReadableStreamDefaultReader};
use crate::streams::readable_stream_pipe_to::PipeTo;
use crate::streams::readable_stream_tee::{ByteTeeBYOBReadRequest, ByteTeeState, DefaultTeeState};

/// A read request, https://streams.spec.whatwg.org/#read-request
#[derive(Clone, Trace)]
pub(crate) enum ReadRequest {
    /// The read request of ReadableStreamDefaultReader's read(), https://streams.spec.whatwg.org/#default-reader-read
    DefaultReaderRead(StoredPromise),
    /// The read request of a read-loop, https://streams.spec.whatwg.org/#read-loop
    ReadLoop(Gc<EmbedderCell<ReadLoop>>),
    /// The read request of getting the next iteration result of a ReadableStream's asynchronous iterator,
    /// https://streams.spec.whatwg.org/#ref-for-dfn-get-the-next-iteration-result
    AsyncIterator {
        reader: Ref<ReadableStreamDefaultReader>,
        promise: StoredPromise,
    },
    /// The read request of ReadableStreamDefaultTee's pullAlgorithm.
    DefaultTee(Gc<EmbedderCell<DefaultTeeState>>),
    /// The read request of ReadableByteStreamTee's pullWithDefaultReader.
    ByteTee(Gc<EmbedderCell<ByteTeeState>>),
    /// The read request through which ReadableStreamPipeTo reads chunks from its source.
    PipeTo(Gc<EmbedderCell<PipeTo>>),
    /// A read request of LibWeb's C++ code.
    Cpp(CppReadRequest),
    /// The read request of the incrementally-read loop, https://fetch.spec.whatwg.org/#incrementally-read-loop
    IncrementallyRead(Gc<EmbedderCell<IncrementalRead>>),
    /// The read request through which the stream that the chunks of a response body are forwarded into reads a chunk,
    /// given the promise of its pull.
    ForwardResponseBody {
        forwarding: Gc<EmbedderCell<ResponseBodyForwarding>>,
        promise: StoredPromise,
    },
}

impl ReadRequest {
    // chunk steps, given chunk
    #[must_use]
    pub(crate) fn chunk_steps(&self, vm: &Vm, chunk: Value) -> Option<Self> {
        match self {
            // Resolve promise with «[ "value" → chunk, "done" → false ]».
            Self::DefaultReaderRead(promise) => promise.resolve(
                vm,
                IteratorResult {
                    value: chunk,
                    done: false,
                },
            ),
            Self::ReadLoop(read_loop) => return ReadLoop::chunk_steps(*read_loop, vm, chunk),
            Self::AsyncIterator { reader, promise } => {
                async_iterator_read_request_steps::chunk_steps(vm, *reader, *promise, chunk);
            }
            Self::DefaultTee(state) => DefaultTeeState::read_request_chunk_steps(*state, vm, chunk),
            Self::ByteTee(state) => ByteTeeState::default_read_request_chunk_steps(*state, vm, chunk),
            Self::PipeTo(pipe_to) => PipeTo::read_request_chunk_steps(*pipe_to, vm, chunk),
            Self::Cpp(read_request) => read_request.chunk_steps(chunk),
            Self::IncrementallyRead(read) => IncrementalRead::chunk_steps(*read, vm, chunk),
            Self::ForwardResponseBody { forwarding, promise } => {
                forwarding.read_request_chunk_steps(vm, *promise, chunk);
            }
        }
        None
    }

    // close steps
    pub(crate) fn close_steps(&self, vm: &Vm) {
        match self {
            // Resolve promise with «[ "value" → undefined, "done" → true ]».
            Self::DefaultReaderRead(promise) => promise.resolve(vm, IteratorResult { value: (), done: true }),
            Self::ReadLoop(read_loop) => read_loop.close_steps(vm),
            Self::AsyncIterator { reader, promise } => {
                async_iterator_read_request_steps::close_steps(vm, *reader, *promise);
            }
            Self::DefaultTee(state) => DefaultTeeState::read_request_close_steps(*state, vm),
            Self::ByteTee(state) => ByteTeeState::default_read_request_close_steps(*state, vm),
            Self::PipeTo(pipe_to) => PipeTo::read_request_close_steps(*pipe_to, vm),
            Self::Cpp(read_request) => read_request.close_steps(),
            Self::IncrementallyRead(read) => IncrementalRead::close_steps(*read, vm),
            Self::ForwardResponseBody { forwarding, promise } => forwarding.read_request_close_steps(vm, *promise),
        }
    }

    // error steps, given e
    pub(crate) fn error_steps(&self, vm: &Vm, error: Value) {
        match self {
            // Reject promise with e.
            Self::DefaultReaderRead(promise) => promise.reject(vm, error),
            Self::ReadLoop(read_loop) => read_loop.error_steps(vm, error),
            Self::AsyncIterator { reader, promise } => {
                async_iterator_read_request_steps::error_steps(vm, *reader, *promise, error);
            }
            Self::DefaultTee(state) => DefaultTeeState::read_request_error_steps(*state, vm, error),
            Self::ByteTee(state) => ByteTeeState::default_read_request_error_steps(*state, vm, error),
            Self::PipeTo(pipe_to) => PipeTo::read_request_error_steps(*pipe_to, vm, error),
            Self::Cpp(read_request) => read_request.error_steps(error),
            Self::IncrementallyRead(read) => IncrementalRead::error_steps(*read, vm),
            Self::ForwardResponseBody { forwarding, promise } => {
                forwarding.read_request_error_steps(vm, *promise, error);
            }
        }
    }
}

/// A read-into request, https://streams.spec.whatwg.org/#read-into-request
#[derive(Clone, Trace)]
pub(crate) enum ReadIntoRequest {
    /// The read-into request of ReadableStreamBYOBReader's read(), https://streams.spec.whatwg.org/#byob-reader-read
    BYOBReaderRead(StoredPromise),
    /// The read-into request of ReadableByteStreamTee's pullWithBYOBReader.
    ByteTee(Gc<EmbedderCell<ByteTeeBYOBReadRequest>>),
}

impl ReadIntoRequest {
    // chunk steps, given chunk
    pub(crate) fn chunk_steps(&self, vm: &Vm, chunk: Value) {
        match self {
            // 1. Resolve promise with «[ "value" → chunk, "done" → false ]».
            Self::BYOBReaderRead(promise) => promise.resolve(
                vm,
                IteratorResult {
                    value: chunk,
                    done: false,
                },
            ),
            Self::ByteTee(read_into_request) => read_into_request.chunk_steps(vm, chunk),
        }
    }

    // close steps, given chunk
    pub(crate) fn close_steps(&self, vm: &Vm, chunk: Value) {
        match self {
            // 1. Resolve promise with «[ "value" → chunk, "done" → true ]».
            Self::BYOBReaderRead(promise) => promise.resolve(
                vm,
                IteratorResult {
                    value: chunk,
                    done: true,
                },
            ),
            Self::ByteTee(read_into_request) => read_into_request.close_steps(vm, chunk),
        }
    }

    // error steps, given e
    pub(crate) fn error_steps(&self, vm: &Vm, error: Value) {
        match self {
            // 1. Reject promise with e.
            Self::BYOBReaderRead(promise) => promise.reject(vm, error),
            Self::ByteTee(read_into_request) => read_into_request.error_steps(vm, error),
        }
    }
}
