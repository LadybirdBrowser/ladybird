/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Transferable streams, https://streams.spec.whatwg.org/#transferrable-streams, which MessagePorts carry.

use libjs_rust::api::NAMES;
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, Must, NativeClosure, NativeFunction, Object, PrimitiveString,
    PropertyKey, Realm, RecordedCell, ThrowCompletionOr, Trace, Value, Vm,
};

use crate::bindings::interface::{Ref, allocate, implementation_of, wrap};
use crate::bindings::promise::exception_value;
use crate::bindings::structured_data::{TransferDataReader, TransferDataWriter};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, PromiseSteps, StoredPromise, StoredValue};
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::html::message_event::MessageEvent;
use crate::html::message_port::MessagePort;
use crate::streams::algorithms::{
    AbortAlgorithm, CancelAlgorithm, CloseAlgorithm, PullAlgorithm, SizeAlgorithm, StartAlgorithm, WriteAlgorithm,
};
use crate::streams::readable_stream::{ReadableStream, initialize_readable_stream};
use crate::streams::readable_stream_default_controller::{
    ReadableStreamDefaultController, readable_stream_default_controller_close,
    readable_stream_default_controller_enqueue, readable_stream_default_controller_error,
    set_up_readable_stream_default_controller,
};
use crate::streams::writable_stream::{WritableStream, initialize_writable_stream};
use crate::streams::writable_stream_default_controller::{
    WritableStreamDefaultController, set_up_writable_stream_default_controller,
    writable_stream_default_controller_error_if_needed,
};

/// Adds the handlers for the port's message and messageerror events.
fn add_handlers(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
    on_message: impl NativeClosure,
    on_message_error: impl NativeClosure,
) {
    let name = const { PropertyKey::from_constant_string("") };
    let on_message = NativeFunction::create_closure(cx.vm(), on_message, 1, &name, Some(cx.realm()), None);
    let on_message_error = NativeFunction::create_closure(cx.vm(), on_message_error, 1, &name, Some(cx.realm()), None);
    port.event_target()
        .add_event_listener(cx, "message", on_message.as_function_object_gc());
    port.event_target()
        .add_event_listener(cx, "messageerror", on_message_error.as_function_object_gc());
}

// https://streams.spec.whatwg.org/#abstract-opdef-packandpostmessage
fn pack_and_post_message(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
    r#type: &str,
    value: Value,
) -> WebIdlResult<()> {
    let vm = cx.vm();

    // 1. Let message be OrdinaryObjectCreate(null).
    let message = Object::create(vm, cx.realm(), None);

    // 2. Perform ! CreateDataProperty(message, "type", type).
    let r#type = Value::from_string(PrimitiveString::create_from_ascii(vm, r#type.as_bytes()));
    message
        .create_data_property(vm, &NAMES.type_, r#type, None, None)
        .must();

    // 3. Perform ! CreateDataProperty(message, "value", value).
    message.create_data_property(vm, &NAMES.value, value, None, None).must();

    // 4. Let targetPort be the port with which port is entangled, if any; otherwise let it be null.
    let target_port = port.entangled_port();

    // 5. Let options be «[ "transfer" → « » ]».
    // 6. Run the message port post message steps providing targetPort, message, and options.
    MessagePort::message_port_post_message_steps(
        port,
        cx,
        target_port,
        Value::from_object(message),
        &[] as &[Gc<Object>],
    )
}

// https://streams.spec.whatwg.org/#abstract-opdef-packandpostmessagehandlingerror
fn pack_and_post_message_handling_error(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
    r#type: &str,
    value: Value,
) -> WebIdlResult<()> {
    // 1. Let result be PackAndPostMessage(port, type, value).
    let result = pack_and_post_message(cx, port, r#type, value);

    // 2. If result is an abrupt completion,
    let Err(exception) = result else {
        // 3. Return result as a completion record.
        return Ok(());
    };
    let error = exception_value(cx.vm(), cx.realm(), exception);

    // 1. Perform ! CrossRealmTransformSendError(port, result.[[Value]]).
    cross_realm_transform_send_error(cx, port, error);

    // 3. Return result as a completion record.
    Err(Exception::Thrown(libjs_rust::api::Throw::new(error)))
}

// https://streams.spec.whatwg.org/#abstract-opdef-crossrealmtransformsenderror
fn cross_realm_transform_send_error(cx: &BrandedCallContext<'_>, port: Ref<MessagePort>, error: Value) {
    // 1. Perform PackAndPostMessage(port, "error", error), discarding the result.
    let _ = pack_and_post_message(cx, port, "error", error);
}

/// The pullAlgorithm of SetUpCrossRealmTransformReadable.
pub(crate) fn cross_realm_transform_pull_algorithm(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
) -> StoredPromise {
    // 1. Perform ! PackAndPostMessage(port, "pull", undefined).
    pack_and_post_message(cx, port, "pull", Value::UNDEFINED).must();

    // 2. Return a promise resolved with undefined.
    StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED)
}

/// The cancelAlgorithm of SetUpCrossRealmTransformReadable, and the abortAlgorithm of
/// SetUpCrossRealmTransformWritable.
pub(crate) fn cross_realm_transform_cancel_algorithm(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
    reason: Value,
) -> StoredPromise {
    // 1. Let result be PackAndPostMessageHandlingError(port, "error", reason).
    let result = pack_and_post_message_handling_error(cx, port, "error", reason);

    // 2. Disentangle port.
    port.disentangle();

    // 3. If result is an abrupt completion, return a promise rejected with result.[[Value]].
    if let Err(exception) = result {
        return StoredPromise::create_rejected_with_exception(cx.vm(), cx.realm(), exception);
    }

    // 4. Otherwise, return a promise resolved with undefined.
    StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED)
}

/// The closeAlgorithm of SetUpCrossRealmTransformWritable.
pub(crate) fn cross_realm_transform_close_algorithm(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
) -> StoredPromise {
    // 1. Perform ! PackAndPostMessage(port, "close", undefined).
    pack_and_post_message(cx, port, "close", Value::UNDEFINED).must();

    // 2. Disentangle port.
    port.disentangle();

    // 3. Return a promise resolved with undefined.
    StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED)
}

/// The abortAlgorithm of SetUpCrossRealmTransformWritable.
pub(crate) fn cross_realm_transform_abort_algorithm(
    cx: &BrandedCallContext<'_>,
    port: Ref<MessagePort>,
    reason: Value,
) -> StoredPromise {
    // 1. Let result be PackAndPostMessageHandlingError(port, "error", reason).
    // 2. Disentangle port.
    // 3. If result is an abrupt completion, return a promise rejected with result.[[Value]].
    // 4. Otherwise, return a promise resolved with undefined.
    cross_realm_transform_cancel_algorithm(cx, port, reason)
}

/// The type and the value of a message that a cross-realm transform received, ! Get(data, "type") and
/// ! Get(data, "value").
fn type_and_value_of_message(vm: &Vm, data: Value) -> (Gc<PrimitiveString>, Value) {
    // 2. Assert: data is an Object.
    assert!(data.is_object());
    let data = data.as_object();

    // 3. Let type be ! Get(data, "type").
    let r#type = data.get(vm, &NAMES.type_).must();

    // 4. Let value be ! Get(data, "value").
    let value = data.get(vm, &NAMES.value).must();

    // 5. Assert: type is a String.
    assert!(r#type.is_string());
    (r#type.as_string(), value)
}

/// A new "DataCloneError" DOMException, which a cross-realm transform errors with when a message cannot be received.
fn data_clone_error(cx: &BrandedCallContext<'_>) -> Value {
    exception_value(
        cx.vm(),
        cx.realm(),
        Exception::dom("DataCloneError", "Unable to transfer stream"),
    )
}

/// The state that the handlers and the algorithms of a cross-realm transform share.
#[derive(Clone, Copy, Trace)]
struct ReadableHandlerState {
    port: Ref<MessagePort>,
    controller: Ref<ReadableStreamDefaultController>,
}

/// The steps of the handler for the port's message event of set_up_cross_realm_transform_readable().
#[derive(Trace)]
struct ReadablePortMessage {
    realm: Gc<Realm>,
    state: ReadableHandlerState,
}

impl NativeClosure for ReadablePortMessage {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        // NB: The port's message event handler is called with a MessageEvent.
        let data = implementation_of::<MessageEvent>(vm.argument(0).as_object()).data_value();
        with_call_context(vm, self.realm, |cx| readable_on_message(cx, self.state, data));
        Ok(Value::UNDEFINED)
    }
}

fn readable_on_message(cx: &BrandedCallContext<'_>, state: ReadableHandlerState, data: Value) {
    let port = state.port;
    let controller = state.controller;

    // 1. Let data be the data of the message.
    // 2. Assert: data is an Object.
    // 3. Let type be ! Get(data, "type").
    // 4. Let value be ! Get(data, "value").
    // 5. Assert: type is a String.
    let (r#type, value) = type_and_value_of_message(cx.vm(), data);
    let r#type = r#type.to_utf8();

    // 6. If type is "chunk",
    if r#type == "chunk" {
        // 1. Perform ! ReadableStreamDefaultControllerEnqueue(controller, value).
        readable_stream_default_controller_enqueue(cx, controller, value).must();
    }
    // 7. Otherwise, if type is "close",
    else if r#type == "close" {
        // 1. Perform ! ReadableStreamDefaultControllerClose(controller).
        readable_stream_default_controller_close(cx, controller);

        // 2. Disentangle port.
        port.disentangle();
    }
    // 8. Otherwise, if type is "error",
    else if r#type == "error" {
        // 1. Perform ! ReadableStreamDefaultControllerError(controller, value).
        readable_stream_default_controller_error(cx, controller, value);

        // 2. Disentangle port.
        port.disentangle();
    }
}

/// The steps of the handler for the port's messageerror event of set_up_cross_realm_transform_readable().
#[derive(Trace)]
struct ReadablePortMessageError {
    realm: Gc<Realm>,
    state: ReadableHandlerState,
}

impl NativeClosure for ReadablePortMessageError {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        with_call_context(vm, self.realm, |cx| readable_on_message_error(cx, self.state));
        Ok(Value::UNDEFINED)
    }
}

fn readable_on_message_error(cx: &BrandedCallContext<'_>, state: ReadableHandlerState) {
    let port = state.port;

    // 1. Let error be a new "DataCloneError" DOMException.
    let error = data_clone_error(cx);

    // 2. Perform ! CrossRealmTransformSendError(port, error).
    cross_realm_transform_send_error(cx, port, error);

    // 3. Perform ! ReadableStreamDefaultControllerError(controller, error).
    readable_stream_default_controller_error(cx, state.controller, error);

    // 4. Disentangle port.
    port.disentangle();
}

// https://streams.spec.whatwg.org/#abstract-opdef-setupcrossrealmtransformreadable
pub(crate) fn set_up_cross_realm_transform_readable(
    cx: &BrandedCallContext<'_>,
    stream: Ref<ReadableStream>,
    port: Ref<MessagePort>,
) {
    stream.set_realm(cx.realm());

    // 1. Perform ! InitializeReadableStream(stream).
    initialize_readable_stream(stream);

    // 2. Let controller be a new ReadableStreamDefaultController.
    let controller = allocate(cx.vm(), ReadableStreamDefaultController::new);
    let state = ReadableHandlerState { port, controller };

    // 3. Add a handler for port’s message event with the following steps:
    let on_message = ReadablePortMessage {
        realm: cx.realm(),
        state,
    };

    // 4. Add a handler for port’s messageerror event with the following steps:
    let on_message_error = ReadablePortMessageError {
        realm: cx.realm(),
        state,
    };
    add_handlers(cx, port, on_message, on_message_error);

    // 5. Enable port’s port message queue.
    MessagePort::enable(port, cx.vm());

    // 6. Let startAlgorithm be an algorithm that returns undefined.
    let start_algorithm = StartAlgorithm::ReturnsUndefined;

    // 7. Let pullAlgorithm be the following steps:
    let pull_algorithm = PullAlgorithm::CrossRealm(port);

    // 8. Let cancelAlgorithm be the following steps, taking a reason argument:
    let cancel_algorithm = CancelAlgorithm::CrossRealm(port);

    // 9. Let sizeAlgorithm be an algorithm that returns 1.
    let size_algorithm = SizeAlgorithm::ReturnsOne;

    // 10. Perform ! SetUpReadableStreamDefaultController(stream, controller, startAlgorithm, pullAlgorithm,
    //     cancelAlgorithm, 0, sizeAlgorithm).
    set_up_readable_stream_default_controller(
        cx,
        stream,
        controller,
        start_algorithm,
        pull_algorithm,
        cancel_algorithm,
        0.0,
        size_algorithm,
    )
    .must();
}

/// The state that the handlers and the writeAlgorithm of SetUpCrossRealmTransformWritable share.
#[derive(Trace)]
pub(crate) struct CrossRealmWritableState {
    port: Ref<MessagePort>,
    controller: Ref<WritableStreamDefaultController>,
    // backpressurePromise
    backpressure_promise: RecordedCell<Option<StoredPromise>>,
}

static CROSS_REALM_WRITABLE_STATE_CLASS: EmbedderClass<CrossRealmWritableState> =
    EmbedderClass::new("CrossRealmTransformWritable");

impl EmbedderValue for CrossRealmWritableState {
    const CLASS: &'static EmbedderClass<Self> = &CROSS_REALM_WRITABLE_STATE_CLASS;
}

impl CrossRealmWritableState {
    /// The writeAlgorithm of SetUpCrossRealmTransformWritable.
    pub(crate) fn write_algorithm(
        this: Gc<EmbedderCell<Self>>,
        cx: &BrandedCallContext<'_>,
        chunk: Value,
    ) -> StoredPromise {
        // 1. If backpressurePromise is undefined, set backpressurePromise to a promise resolved with undefined.
        let backpressure_promise = match this.backpressure_promise.get() {
            Some(backpressure_promise) => backpressure_promise,
            None => {
                let backpressure_promise = StoredPromise::create_resolved(cx.vm(), cx.realm(), world::Value::UNDEFINED);
                this.backpressure_promise.set(Some(backpressure_promise));
                backpressure_promise
            }
        };

        // AD-HOC: The steps below return a promise that they create when they run, but the error of
        //         PackAndPostMessageHandlingError has to reach the original ReadableStream, which WPT tests: the
        //         promise that reacting to backpressurePromise returns is the one that they reject or resolve.
        let reaction_promise = StoredPromise::create(cx.vm(), cx.realm());

        // 2. Return the result of reacting to backpressurePromise with the following fulfillment steps:
        backpressure_promise.upon_fulfillment(
            cx.vm(),
            BackpressureSettled {
                state: this,
                reaction_promise,
                chunk: chunk.into(),
            },
        );
        reaction_promise
    }

    /// Resolves backpressurePromise with undefined and sets it to undefined, if it is not undefined.
    fn resolve_backpressure_promise(&self, vm: &Vm) {
        // 1. If backpressurePromise is not undefined,
        if let Some(backpressure_promise) = self.backpressure_promise.take() {
            // 1. Resolve backpressurePromise with undefined.
            // 2. Set backpressurePromise to undefined.
            backpressure_promise.resolve(vm, world::Value::UNDEFINED);
        }
    }
}

/// The steps of the handler for the port's message event of set_up_cross_realm_transform_writable().
#[derive(Trace)]
struct WritablePortMessage {
    realm: Gc<Realm>,
    state: Gc<EmbedderCell<CrossRealmWritableState>>,
}

impl NativeClosure for WritablePortMessage {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        // NB: The port's message event handler is called with a MessageEvent.
        let data = implementation_of::<MessageEvent>(vm.argument(0).as_object()).data_value();
        with_call_context(vm, self.realm, |cx| writable_on_message(cx, self.state, data));
        Ok(Value::UNDEFINED)
    }
}

fn writable_on_message(cx: &BrandedCallContext<'_>, state: Gc<EmbedderCell<CrossRealmWritableState>>, data: Value) {
    // 1. Let data be the data of the message.
    // 2. Assert: data is an Object.
    // 3. Let type be ! Get(data, "type").
    // 4. Let value be ! Get(data, "value").
    // 5. Assert: type is a String.
    let (r#type, value) = type_and_value_of_message(cx.vm(), data);
    let r#type = r#type.to_utf8();

    // 6. If type is "pull",
    if r#type == "pull" {
        // 1. If backpressurePromise is not undefined,
        state.resolve_backpressure_promise(cx.vm());
    }
    // 7. Otherwise, if type is "error",
    else if r#type == "error" {
        // 1. Perform ! WritableStreamDefaultControllerErrorIfNeeded(controller, value).
        writable_stream_default_controller_error_if_needed(cx, state.controller, value);

        // 2. If backpressurePromise is not undefined,
        state.resolve_backpressure_promise(cx.vm());
    }
}

/// The steps of the handler for the port's messageerror event of set_up_cross_realm_transform_writable().
#[derive(Trace)]
struct WritablePortMessageError {
    realm: Gc<Realm>,
    state: Gc<EmbedderCell<CrossRealmWritableState>>,
}

impl NativeClosure for WritablePortMessageError {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        with_call_context(vm, self.realm, |cx| writable_on_message_error(cx, self.state));
        Ok(Value::UNDEFINED)
    }
}

fn writable_on_message_error(cx: &BrandedCallContext<'_>, state: Gc<EmbedderCell<CrossRealmWritableState>>) {
    // 1. Let error be a new "DataCloneError" DOMException.
    let error = data_clone_error(cx);

    // 2. Perform ! CrossRealmTransformSendError(port, error).
    cross_realm_transform_send_error(cx, state.port, error);

    // 3. Perform ! WritableStreamDefaultControllerErrorIfNeeded(controller, error).
    writable_stream_default_controller_error_if_needed(cx, state.controller, error);

    // 4. Disentangle port.
    state.port.disentangle();
}

// https://streams.spec.whatwg.org/#abstract-opdef-setupcrossrealmtransformwritable
pub(crate) fn set_up_cross_realm_transform_writable(
    cx: &BrandedCallContext<'_>,
    stream: Ref<WritableStream>,
    port: Ref<MessagePort>,
) {
    // 1. Perform ! InitializeWritableStream(stream).
    initialize_writable_stream(cx.vm(), stream);

    // 2. Let controller be a new WritableStreamDefaultController.
    let controller = allocate(cx.vm(), WritableStreamDefaultController::new);

    // 3. Let backpressurePromise be a new promise.
    let state = CROSS_REALM_WRITABLE_STATE_CLASS.allocate(cx.vm(), |_| CrossRealmWritableState {
        port,
        controller,
        backpressure_promise: RecordedCell::new(Some(StoredPromise::create(cx.vm(), cx.realm()))),
    });

    // 4. Add a handler for port’s message event with the following steps:
    let on_message = WritablePortMessage {
        realm: cx.realm(),
        state,
    };

    // 5. Add a handler for port’s messageerror event with the following steps:
    let on_message_error = WritablePortMessageError {
        realm: cx.realm(),
        state,
    };
    add_handlers(cx, port, on_message, on_message_error);

    // 6. Enable port’s port message queue.
    MessagePort::enable(port, cx.vm());

    // 7. Let startAlgorithm be an algorithm that returns undefined.
    let start_algorithm = StartAlgorithm::ReturnsUndefined;

    // 8. Let writeAlgorithm be the following steps, taking a chunk argument:
    let write_algorithm = WriteAlgorithm::CrossRealm(state);

    // 9. Let closeAlgorithm be the following steps:
    let close_algorithm = CloseAlgorithm::CrossRealm(port);

    // 10. Let abortAlgorithm be the following steps, taking a reason argument:
    let abort_algorithm = AbortAlgorithm::CrossRealm(port);

    // 11. Let sizeAlgorithm be an algorithm that returns 1.
    let size_algorithm = SizeAlgorithm::ReturnsOne;

    // 12. Perform ! SetUpWritableStreamDefaultController(stream, controller, startAlgorithm, writeAlgorithm,
    //     closeAlgorithm, abortAlgorithm, 1, sizeAlgorithm).
    set_up_writable_stream_default_controller(
        cx,
        stream,
        controller,
        start_algorithm,
        write_algorithm,
        close_algorithm,
        abort_algorithm,
        1.0,
        size_algorithm,
    )
    .must();
}

/// Two new MessagePorts in the current realm, entangled with each other.
pub(crate) fn create_entangled_ports(cx: &BrandedCallContext<'_>) -> (Ref<MessagePort>, Ref<MessagePort>) {
    let port1 = MessagePort::create(cx.vm(), cx.realm());
    let port2 = MessagePort::create(cx.vm(), cx.realm());
    MessagePort::entangle(cx.vm(), port1, port2);
    (port1, port2)
}

/// Sets the data holder to ! StructuredSerializeWithTransfer(port, « port »).
pub(crate) fn serialize_message_port(
    cx: &BrandedCallContext<'_>,
    data_holder: &mut TransferDataWriter,
    port: Ref<MessagePort>,
) {
    data_holder
        .write_transferred_value(cx, Value::from_object(wrap(cx, port)))
        .must();
}

/// The MessagePort of ! StructuredDeserializeWithTransfer(dataHolder.[[port]], the current Realm).
pub(crate) fn deserialize_message_port(
    cx: &BrandedCallContext<'_>,
    data_holder: &mut TransferDataReader,
) -> Ref<MessagePort> {
    let deserialized = data_holder.read_transferred_value(cx).must();
    implementation_of(deserialized.as_object())
}

/// Upon fulfillment of backpressurePromise in SetUpCrossRealmTransformWritable,
/// https://streams.spec.whatwg.org/#abstract-opdef-setupcrossrealmtransformwritable
#[derive(Clone, Copy, Trace)]
struct BackpressureSettled {
    state: Gc<EmbedderCell<CrossRealmWritableState>>,
    reaction_promise: StoredPromise,
    chunk: StoredValue,
}

impl PromiseSteps for BackpressureSettled {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self {
            state: this,
            reaction_promise,
            chunk,
        } = self;
        // 1. Set backpressurePromise to a new promise.
        this.backpressure_promise
            .set(Some(StoredPromise::create(cx.vm(), cx.realm())));

        // 2. Let result be PackAndPostMessageHandlingError(port, "chunk", chunk).
        let result = pack_and_post_message_handling_error(cx, this.port, "chunk", chunk.raw());

        match result {
            // 3. If result is an abrupt completion,
            Err(exception) => {
                // 1. Disentangle port.
                this.port.disentangle();

                // 2. Return a promise rejected with result.[[Value]].
                reaction_promise.reject_with_exception(cx.vm(), exception);
            }
            // 4. Otherwise, return a promise resolved with undefined.
            Ok(()) => reaction_promise.resolve(cx.vm(), world::Value::UNDEFINED),
        }
        Ok(world::Value::UNDEFINED)
    }
}
