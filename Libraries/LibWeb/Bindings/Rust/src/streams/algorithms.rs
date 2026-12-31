/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The algorithms that streams and their controllers are set up with: one variant for each way the Streams Standard,
//! or a specification that sets a stream up, defines one, holding what its steps refer to. The steps of a variant are
//! next to the abstract operation that defines them.

use libjs_rust::api::{EmbedderCell, Gc, IteratorRecord, ThrowCompletionOr, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::callback::{CallbackFunction, PromiseCallbackFunction, TypedCallbackFunction};
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::{self, StoredPromise, StoredValue};
use crate::fetch::fetching::{CppBodyStreamPullSource, ResponseBodyForwarding};
use crate::file_system::file_system_writable_file_stream::{FileSystemWritableFileStream, write_a_chunk};
use crate::html::message_port::MessagePort;
use crate::internals::byte_stream::UnpulledBytes;
use crate::streams::cpp::{CppPromiseAlgorithm, CppSteps};
use crate::streams::cross_realm_transform::{
    CrossRealmWritableState, cross_realm_transform_abort_algorithm, cross_realm_transform_cancel_algorithm,
    cross_realm_transform_close_algorithm, cross_realm_transform_pull_algorithm,
};
use crate::streams::generic_transform_stream::RustTransformSteps;
use crate::streams::readable_stream::{
    ReadableStream, readable_stream_from_iterable_cancel_algorithm, readable_stream_from_iterable_pull_algorithm,
};
use crate::streams::readable_stream_tee::{ByteTeeState, DefaultTeeState};
use crate::streams::transform_stream::{
    TransformStream, transform_stream_default_sink_abort_algorithm, transform_stream_default_sink_close_algorithm,
    transform_stream_default_sink_write_algorithm, transform_stream_default_source_cancel_algorithm,
    transform_stream_default_source_pull_algorithm,
};
use crate::streams::transform_stream_default_controller::{
    TransformStreamDefaultController, transform_stream_default_controller_enqueue,
};
use crate::streams::underlying_source::ReadableStreamController;
use crate::streams::writable_stream_default_controller::WritableStreamDefaultController;
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;

/// A promise resolved with undefined in the realm of the context.
fn resolved_with_undefined(cx: &BrandedCallContext<'_>) -> StoredPromise {
    StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED)
}

/// The startAlgorithm of a stream, which its set-up runs once.
pub(crate) enum StartAlgorithm {
    /// An algorithm that returns undefined.
    ReturnsUndefined,
    /// An algorithm that returns the result of invoking `start` with argument list « controller » and callback this
    /// value `this_value`.
    Callback {
        start: CallbackFunction,
        this_value: StoredValue,
        controller: StoredValue,
    },
    /// An algorithm that returns the promise.
    ReturnsPromise(StoredPromise),
}

impl StartAlgorithm {
    pub(crate) fn run(self, vm: &Vm) -> WebIdlResult<Value> {
        match self {
            Self::ReturnsUndefined => Ok(Value::UNDEFINED),
            Self::Callback {
                start,
                this_value,
                controller,
            } => Ok(start.invoke_detached(vm, this_value, (controller,))?.raw()),
            Self::ReturnsPromise(promise) => Ok(Value::from_object(promise.raw().promise())),
        }
    }
}

/// The pullAlgorithm of a readable stream's controller, https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-pullalgorithm
#[derive(Clone, Trace)]
pub(crate) enum PullAlgorithm {
    /// An algorithm that returns a promise resolved with undefined.
    ReturnsResolvedUndefined,
    /// An algorithm that returns the result of invoking `pull` with argument list « controller » and callback this
    /// value `underlying_source`.
    Callback {
        pull: PromiseCallbackFunction,
        underlying_source: StoredValue,
        controller: ReadableStreamController,
    },
    /// The pullAlgorithm of ReadableStreamFromIterable.
    FromIterable {
        stream: Ref<ReadableStream>,
        iterator_record: Gc<IteratorRecord>,
    },
    /// The pullAlgorithm of ReadableStreamDefaultTee.
    DefaultTee(Gc<EmbedderCell<DefaultTeeState>>),
    /// The pull1Algorithm or the pull2Algorithm of ReadableByteStreamTee.
    ByteTee {
        state: Gc<EmbedderCell<ByteTeeState>>,
        for_branch2: bool,
    },
    /// The pullAlgorithm of InitializeTransformStream.
    TransformStream(Ref<TransformStream>),
    /// The pullAlgorithm of SetUpCrossRealmTransformReadable.
    CrossRealm(Ref<MessagePort>),
    /// The pullAlgorithmWrapper of setting up a ReadableStream with byte reading support, given the pullAlgorithm that
    /// C++ set the stream up with, if any.
    WithByteReadingSupport(Option<CppPromiseAlgorithm>),
    /// The pullAlgorithm of the stream that the chunks of a response body are forwarded into.
    ForwardResponseBody(Gc<EmbedderCell<ResponseBodyForwarding>>),
    /// The pullAlgorithm of a stream that a test makes of bytes.
    UnpulledBytes(Gc<EmbedderCell<UnpulledBytes>>),
}

impl PullAlgorithm {
    /// Performs the algorithm, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>) -> StoredPromise {
        match self {
            Self::ReturnsResolvedUndefined => resolved_with_undefined(cx),
            Self::Callback {
                pull,
                underlying_source,
                controller,
            } => pull.invoke(cx.vm(), *underlying_source, (controller.to_js(cx),)),
            Self::FromIterable {
                stream,
                iterator_record,
            } => readable_stream_from_iterable_pull_algorithm(cx, *stream, *iterator_record),
            Self::DefaultTee(state) => DefaultTeeState::pull_algorithm(*state, cx),
            Self::ByteTee { state, for_branch2 } => {
                if *for_branch2 {
                    ByteTeeState::pull2_algorithm(*state, cx)
                } else {
                    ByteTeeState::pull1_algorithm(*state, cx)
                }
            }
            Self::TransformStream(stream) => transform_stream_default_source_pull_algorithm(cx, *stream),
            Self::CrossRealm(port) => cross_realm_transform_pull_algorithm(cx, *port),
            Self::WithByteReadingSupport(pull_algorithm) => {
                // 1. Let result be the result of running pullAlgorithm, if pullAlgorithm was given, or null otherwise.
                //    If this throws an exception e, return a promise rejected with e.
                // 2. If result is a Promise, then return result.
                if let Some(pull_algorithm) = pull_algorithm {
                    return pull_algorithm.call();
                }

                // 3. Return a promise resolved with undefined.
                resolved_with_undefined(cx)
            }
            Self::ForwardResponseBody(forwarding) => ResponseBodyForwarding::pull_algorithm(*forwarding, cx),
            Self::UnpulledBytes(bytes) => {
                bytes.pull(cx.vm());
                resolved_with_undefined(cx)
            }
        }
    }
}

/// The cancelAlgorithm of a readable stream's controller or of a TransformStreamDefaultController,
/// https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-cancelalgorithm
#[derive(Clone, Trace)]
pub(crate) enum CancelAlgorithm {
    /// An algorithm that returns a promise resolved with undefined.
    ReturnsResolvedUndefined,
    /// An algorithm that takes an argument reason and returns the result of invoking `cancel` with argument list
    /// « reason » and callback this value `this_value`.
    Callback {
        cancel: PromiseCallbackFunction,
        this_value: StoredValue,
    },
    /// The cancelAlgorithm of ReadableStreamFromIterable.
    FromIterable { iterator_record: Gc<IteratorRecord> },
    /// The cancel1Algorithm or the cancel2Algorithm of ReadableStreamDefaultTee.
    DefaultTee {
        state: Gc<EmbedderCell<DefaultTeeState>>,
        for_branch2: bool,
    },
    /// The cancel1Algorithm or the cancel2Algorithm of ReadableByteStreamTee.
    ByteTee {
        state: Gc<EmbedderCell<ByteTeeState>>,
        for_branch2: bool,
    },
    /// The cancelAlgorithm of InitializeTransformStream.
    TransformStream(Ref<TransformStream>),
    /// The cancelAlgorithm of SetUpCrossRealmTransformReadable.
    CrossRealm(Ref<MessagePort>),
    /// The cancelAlgorithm of the body stream of an HTTP-network fetch.
    BodyStreamPullSource(CppBodyStreamPullSource),
    /// The cancelAlgorithm of the stream that the chunks of a response body are forwarded into.
    ForwardResponseBody(Gc<EmbedderCell<ResponseBodyForwarding>>),
}

impl CancelAlgorithm {
    /// Performs the algorithm given the reason, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>, reason: Value) -> StoredPromise {
        match self {
            Self::ReturnsResolvedUndefined => resolved_with_undefined(cx),
            Self::Callback { cancel, this_value } => cancel.invoke(cx.vm(), *this_value, (reason,)),
            Self::FromIterable { iterator_record } => {
                let reason = StoredValue::from(reason).load_mirroring_a_promise(cx).raw();
                readable_stream_from_iterable_cancel_algorithm(cx, *iterator_record, reason)
            }
            Self::DefaultTee { state, for_branch2 } => {
                if *for_branch2 {
                    DefaultTeeState::cancel2_algorithm(*state, cx, reason)
                } else {
                    DefaultTeeState::cancel1_algorithm(*state, cx, reason)
                }
            }
            Self::ByteTee { state, for_branch2 } => {
                if *for_branch2 {
                    ByteTeeState::cancel2_algorithm(*state, cx, reason)
                } else {
                    ByteTeeState::cancel1_algorithm(*state, cx, reason)
                }
            }
            Self::TransformStream(stream) => transform_stream_default_source_cancel_algorithm(cx, *stream, reason),
            Self::CrossRealm(port) => cross_realm_transform_cancel_algorithm(cx, *port, reason),
            Self::BodyStreamPullSource(pull_source) => pull_source.cancel_algorithm(cx, reason),
            Self::ForwardResponseBody(forwarding) => forwarding.cancel_algorithm(cx.vm(), reason),
        }
    }
}

/// The strategySizeAlgorithm of a controller, https://streams.spec.whatwg.org/#readablestreamdefaultcontroller-strategysizealgorithm
#[derive(Clone, Trace)]
pub(crate) enum SizeAlgorithm {
    /// An algorithm that returns 1.
    ReturnsOne,
    /// An algorithm that returns the result of invoking strategy["size"] with argument list « chunk ».
    Strategy(TypedCallbackFunction<f64>),
}

impl SizeAlgorithm {
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>, chunk: Value) -> ThrowCompletionOr<Value> {
        match self {
            Self::ReturnsOne => Ok(Value::from_i32(1)),
            Self::Strategy(size) => {
                // NB: The callback converts the result to an unrestricted double in its realm, before it leaves its
                //     world.
                let size = size
                    .invoke(cx.vm(), (chunk,))
                    .map_err(|exception| exception.throw(cx))?;
                Ok(Value::from_f64(size))
            }
        }
    }
}

/// The writeAlgorithm of a WritableStreamDefaultController, https://streams.spec.whatwg.org/#writablestreamdefaultcontroller-writealgorithm
#[derive(Clone, Trace)]
pub(crate) enum WriteAlgorithm {
    /// An algorithm that returns a promise resolved with undefined.
    ReturnsResolvedUndefined,
    /// An algorithm that takes an argument chunk and returns the result of invoking `write` with argument list
    /// « chunk, controller » and callback this value `underlying_sink`.
    Callback {
        write: PromiseCallbackFunction,
        underlying_sink: StoredValue,
        controller: Ref<WritableStreamDefaultController>,
    },
    /// The writeAlgorithm of InitializeTransformStream.
    TransformStream(Ref<TransformStream>),
    /// The writeAlgorithm of SetUpCrossRealmTransformWritable.
    CrossRealm(Gc<EmbedderCell<CrossRealmWritableState>>),
    /// The writeAlgorithm of creating a new FileSystemWritableFileStream.
    FileSystemWritableFileStream(Ref<FileSystemWritableFileStream>),
    /// The writeAlgorithm of the [[writable]] of an RTCRtpScriptTransformer.
    RTCRtpScriptTransformer(Ref<RTCRtpScriptTransformer>),
}

impl WriteAlgorithm {
    /// Performs the algorithm given the chunk, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>, chunk: Value) -> StoredPromise {
        match self {
            Self::ReturnsResolvedUndefined => resolved_with_undefined(cx),
            Self::Callback {
                write,
                underlying_sink,
                controller,
            } => write.invoke(cx.vm(), *underlying_sink, (chunk, *controller)),
            Self::TransformStream(stream) => transform_stream_default_sink_write_algorithm(cx, *stream, chunk),
            Self::CrossRealm(state) => CrossRealmWritableState::write_algorithm(*state, cx, chunk),
            Self::FileSystemWritableFileStream(stream) => write_a_chunk(cx, *stream, chunk),
            Self::RTCRtpScriptTransformer(transformer) => transformer.write_algorithm(cx, chunk),
        }
    }
}

/// The closeAlgorithm of a WritableStreamDefaultController, https://streams.spec.whatwg.org/#writablestreamdefaultcontroller-closealgorithm
#[derive(Clone, Trace)]
pub(crate) enum CloseAlgorithm {
    /// An algorithm that returns a promise resolved with undefined.
    ReturnsResolvedUndefined,
    /// An algorithm that returns the result of invoking `close` with argument list « » and callback this value
    /// `underlying_sink`.
    Callback {
        close: PromiseCallbackFunction,
        underlying_sink: StoredValue,
    },
    /// The closeAlgorithm of InitializeTransformStream.
    TransformStream(Ref<TransformStream>),
    /// The closeAlgorithm of SetUpCrossRealmTransformWritable.
    CrossRealm(Ref<MessagePort>),
    /// The closeAlgorithm of creating a new FileSystemWritableFileStream.
    FileSystemWritableFileStream(Ref<FileSystemWritableFileStream>),
}

impl CloseAlgorithm {
    /// Performs the algorithm, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>) -> StoredPromise {
        match self {
            Self::ReturnsResolvedUndefined => resolved_with_undefined(cx),
            Self::Callback { close, underlying_sink } => close.invoke(cx.vm(), *underlying_sink, ()),
            Self::TransformStream(stream) => transform_stream_default_sink_close_algorithm(cx, *stream),
            Self::CrossRealm(port) => cross_realm_transform_close_algorithm(cx, *port),
            Self::FileSystemWritableFileStream(stream) => FileSystemWritableFileStream::close_algorithm(*stream, cx),
        }
    }
}

/// The abortAlgorithm of a WritableStreamDefaultController, https://streams.spec.whatwg.org/#writablestreamdefaultcontroller-abortalgorithm
#[derive(Clone, Trace)]
pub(crate) enum AbortAlgorithm {
    /// An algorithm that returns a promise resolved with undefined.
    ReturnsResolvedUndefined,
    /// An algorithm that takes an argument reason and returns the result of invoking `abort` with argument list
    /// « reason » and callback this value `underlying_sink`.
    Callback {
        abort: PromiseCallbackFunction,
        underlying_sink: StoredValue,
    },
    /// The abortAlgorithm of InitializeTransformStream.
    TransformStream(Ref<TransformStream>),
    /// The abortAlgorithm of SetUpCrossRealmTransformWritable.
    CrossRealm(Ref<MessagePort>),
    /// The abortAlgorithm of creating a new FileSystemWritableFileStream.
    FileSystemWritableFileStream(Ref<FileSystemWritableFileStream>),
}

impl AbortAlgorithm {
    /// Performs the algorithm given the reason, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>, reason: Value) -> StoredPromise {
        match self {
            Self::ReturnsResolvedUndefined => resolved_with_undefined(cx),
            Self::Callback { abort, underlying_sink } => abort.invoke(cx.vm(), *underlying_sink, (reason,)),
            Self::TransformStream(stream) => transform_stream_default_sink_abort_algorithm(cx, *stream, reason),
            Self::CrossRealm(port) => cross_realm_transform_abort_algorithm(cx, *port, reason),
            Self::FileSystemWritableFileStream(stream) => FileSystemWritableFileStream::abort_algorithm(*stream, cx),
        }
    }
}

/// The transformAlgorithm of a TransformStreamDefaultController, https://streams.spec.whatwg.org/#transformstreamdefaultcontroller-transformalgorithm
#[derive(Clone, Trace)]
pub(crate) enum TransformAlgorithm {
    /// An algorithm that takes an argument chunk and returns the result of invoking `transform` with argument list
    /// « chunk, controller » and callback this value `transformer`.
    Callback {
        transform: PromiseCallbackFunction,
        transformer: StoredValue,
        controller: Ref<TransformStreamDefaultController>,
    },
    /// The transformAlgorithm of SetUpTransformStreamDefaultControllerFromTransformer for a transformer without a
    /// transform member, which enqueues the chunk.
    Enqueue(Ref<TransformStreamDefaultController>),
    /// The transformAlgorithmWrapper of setting up a TransformStream, given steps of an implementation in Rust.
    RustWrapper(RustTransformSteps),
    /// The transformAlgorithm of an identity TransformStream, which enqueues the chunk in the stream,
    /// https://streams.spec.whatwg.org/#create-an-identity-transformstream
    Identity(Ref<TransformStream>),
}

impl TransformAlgorithm {
    /// Performs the algorithm given the chunk, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>, chunk: Value) -> StoredPromise {
        match self {
            Self::Callback {
                transform,
                transformer,
                controller,
            } => transform.invoke(cx.vm(), *transformer, (chunk, *controller)),
            Self::Enqueue(controller) => {
                // 1. Let result be TransformStreamDefaultControllerEnqueue(controller, chunk).
                // 2. If result is an abrupt completion, return a promise rejected with result.[[Value]].
                if let Err(exception) = transform_stream_default_controller_enqueue(cx, *controller, chunk) {
                    let reason = crate::bindings::promise::exception_value(cx.vm(), cx.realm(), exception);
                    return StoredPromise::create_rejected(cx.vm(), cx.realm(), reason);
                }

                // 3. Otherwise, return a promise resolved with undefined.
                resolved_with_undefined(cx)
            }
            Self::RustWrapper(steps) => steps.transform(cx, chunk),
            Self::Identity(stream) => {
                // NB: The result of an algorithm that is not a promise is a promise resolved with undefined, and an
                //     exception that it throws rejects the promise.
                if let Err(exception) = TransformStream::enqueue(*stream, cx.vm(), chunk) {
                    let reason = crate::bindings::promise::exception_value(cx.vm(), cx.realm(), exception);
                    return StoredPromise::create_rejected(cx.vm(), cx.realm(), reason);
                }
                resolved_with_undefined(cx)
            }
        }
    }
}

/// The flushAlgorithm of a TransformStreamDefaultController, https://streams.spec.whatwg.org/#transformstreamdefaultcontroller-flushalgorithm
#[derive(Clone, Trace)]
pub(crate) enum FlushAlgorithm {
    /// An algorithm that returns a promise resolved with undefined.
    ReturnsResolvedUndefined,
    /// An algorithm that returns the result of invoking `flush` with argument list « controller » and callback this
    /// value `transformer`.
    Callback {
        flush: PromiseCallbackFunction,
        transformer: StoredValue,
        controller: Ref<TransformStreamDefaultController>,
    },
    /// The flushAlgorithmWrapper of setting up a TransformStream, given steps of an implementation in Rust.
    RustWrapper(RustTransformSteps),
    /// An algorithm that runs steps of LibWeb's C++ code and returns a promise resolved with undefined.
    RunSteps(CppSteps),
}

impl FlushAlgorithm {
    /// Performs the algorithm, with the context of the realm of the stream.
    pub(crate) fn run(&self, cx: &BrandedCallContext<'_>) -> StoredPromise {
        match self {
            Self::ReturnsResolvedUndefined => resolved_with_undefined(cx),
            Self::Callback {
                flush,
                transformer,
                controller,
            } => flush.invoke(cx.vm(), *transformer, (*controller,)),
            Self::RustWrapper(steps) => steps.flush(cx),
            Self::RunSteps(steps) => {
                steps.call();
                resolved_with_undefined(cx)
            }
        }
    }
}
