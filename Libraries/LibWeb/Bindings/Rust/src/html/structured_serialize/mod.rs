/*
 * Copyright (c) 2022, Daniel Ehrenberg <dan@littledan.dev>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Safe passing of structured data, https://html.spec.whatwg.org/multipage/structured-data.html
//!
//! The algorithms run here, and write and read their records through writer.rs and reader.rs.

pub(crate) mod cpp;
pub(crate) mod exports;
pub(crate) mod memory;
pub(crate) mod message_record;
pub(crate) mod reader;
pub(crate) mod serializable;
pub(crate) mod transfer_data_holder;
pub(crate) mod transfer_record;
pub(crate) mod writer;

use ak::Utf16String;
use libjs_rust::api::NAMES;
use libjs_rust::api::{
    Array, ArrayBuffer, ArrayBufferOrder, ArrayBufferShared, BigIntObject, BooleanObject, ByteLength, DataView, Date,
    ErrorKind, ErrorType as JsErrorType, Gc, Map, MarkedVec, Must, NumberObject, Object, PrimitiveString, PropertyKey,
    PropertyKind, ProxyObject, Realm, RegExpObject, Set, StringObject, ThrowCompletionOr, TypedArrayBase,
    TypedArrayKind, Value, Vm, create_byte_data_block, detach_array_buffer, is_typed_array_out_of_bounds,
    is_view_out_of_bounds, length_of_array_like, make_data_view_with_buffer_witness_record,
    make_typed_array_with_buffer_witness_record, regexp_create,
};
use libwebcommon_rust::html::serialization_records::{SerializationType, ValueTag};

use crate::bindings::interface::{
    Interface, Ref, implementation_if_wrapper, implementation_of, is_exact_wrapper, with_temporary_execution_context,
    wrap,
};
use crate::bindings::intrinsics::is_exposed;
use crate::bindings::realm_data::{
    entry_through_handle, is_of_another_world, page_object_of_handle, page_object_of_view,
};
use crate::bindings::structured_data::{
    SerializationReader, SerializationWriter, TransferDataReader, TransferDataWriter, Transferable,
};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;
use crate::bindings::world::{same_platform_object_in_realm, with_call_context};
use crate::bindings::{Exception, WebIdlResult};
use crate::html::image_bitmap::ImageBitmap;
use crate::html::message_port::MessagePort;
use crate::html::offscreen_canvas::OffscreenCanvas;
use crate::html::structured_serialize::cpp::{
    SharedPixelBuffers, current_settings_object_agent_cluster,
    current_settings_object_cross_origin_isolated_capability, data_clone_error_from_serialization_error,
    gather_image_bitmap_pixels, realm_agent_cluster,
};
use crate::html::structured_serialize::memory::{DeserializationMemory, SerializationMemory};
use crate::html::structured_serialize::message_record::MessageRecord;
use crate::html::structured_serialize::reader::StructuredSerializeReader;
use crate::html::structured_serialize::serializable::{
    SERIALIZABLE_PAYLOAD_VERSION, serializable_interface_name, serializable_interface_storage_identifier,
};
use crate::html::structured_serialize::transfer_data_holder::TransferDataHolder;
use crate::html::structured_serialize::transfer_record::{TransferRecord, TransferRecordRef};
use crate::html::structured_serialize::writer::StructuredSerializeWriter;
use crate::streams::readable_stream::ReadableStream;
use crate::streams::transform_stream::TransformStream;
use crate::streams::writable_stream::WritableStream;
use crate::web_codecs::video_frame::VideoFrame;
use crate::web_extensions::page_access::check_page_access;

/// The types of the data holders of a transfer, which only IPC carries.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum TransferType {
    MessagePort = 1,
    ArrayBuffer = 2,
    ResizableArrayBuffer = 3,
    ReadableStream = 4,
    WritableStream = 5,
    TransformStream = 6,
    ImageBitmap = 7,
    OffscreenCanvas = 8,
    VideoFrame = 9,
}

impl TransferType {
    fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::MessagePort,
            2 => Self::ArrayBuffer,
            3 => Self::ResizableArrayBuffer,
            4 => Self::ReadableStream,
            5 => Self::WritableStream,
            6 => Self::TransformStream,
            7 => Self::ImageBitmap,
            8 => Self::OffscreenCanvas,
            9 => Self::VideoFrame,
            _ => return None,
        })
    }
}

/// A platform object that is a transferable object, which has a [[Detached]] internal slot.
#[derive(Clone, Copy)]
enum TransferablePlatformObject {
    MessagePort(Ref<MessagePort>),
    ReadableStream(Ref<ReadableStream>),
    WritableStream(Ref<WritableStream>),
    TransformStream(Ref<TransformStream>),
    ImageBitmap(Ref<ImageBitmap>),
    VideoFrame(Ref<VideoFrame>),
    OffscreenCanvas(Ref<OffscreenCanvas>),
}

impl TransferablePlatformObject {
    fn from_object(object: Gc<Object>) -> Option<Self> {
        if let Some(port) = implementation_if_wrapper(object) {
            return Some(Self::MessagePort(port));
        }
        if let Some(stream) = implementation_if_wrapper(object) {
            return Some(Self::ReadableStream(stream));
        }
        // NB: An object of an interface that inherits from WritableStream is not a transferable object.
        if is_exact_wrapper::<WritableStream>(object) {
            return Some(Self::WritableStream(implementation_of(object)));
        }
        if let Some(stream) = implementation_if_wrapper(object) {
            return Some(Self::TransformStream(stream));
        }
        if let Some(frame) = implementation_if_wrapper(object) {
            return Some(Self::VideoFrame(frame));
        }
        if let Some(image_bitmap) = implementation_if_wrapper(object) {
            return Some(Self::ImageBitmap(image_bitmap));
        }
        implementation_if_wrapper(object).map(Self::OffscreenCanvas)
    }

    /// The identifier of the primary interface of the object.
    fn primary_interface(self) -> TransferType {
        match self {
            Self::MessagePort(_) => TransferType::MessagePort,
            Self::ReadableStream(_) => TransferType::ReadableStream,
            Self::WritableStream(_) => TransferType::WritableStream,
            Self::TransformStream(_) => TransferType::TransformStream,
            Self::ImageBitmap(_) => TransferType::ImageBitmap,
            Self::VideoFrame(_) => TransferType::VideoFrame,
            Self::OffscreenCanvas(_) => TransferType::OffscreenCanvas,
        }
    }

    // https://html.spec.whatwg.org/multipage/structured-data.html#detached
    fn is_detached(self) -> bool {
        match self {
            Self::MessagePort(port) => port.detached().get(),
            Self::ReadableStream(stream) => stream.detached().get(),
            Self::WritableStream(stream) => stream.detached().get(),
            Self::TransformStream(stream) => stream.detached().get(),
            Self::ImageBitmap(image_bitmap) => image_bitmap.detached().get(),
            Self::VideoFrame(frame) => frame.detached().get(),
            Self::OffscreenCanvas(offscreen_canvas) => offscreen_canvas.detached().get(),
        }
    }

    fn set_detached(self) {
        match self {
            Self::MessagePort(port) => port.detached().set(true),
            Self::ReadableStream(stream) => stream.detached().set(true),
            Self::WritableStream(stream) => stream.detached().set(true),
            Self::TransformStream(stream) => stream.detached().set(true),
            Self::ImageBitmap(image_bitmap) => image_bitmap.detached().set(true),
            Self::VideoFrame(frame) => frame.detached().set(true),
            Self::OffscreenCanvas(offscreen_canvas) => offscreen_canvas.detached().set(true),
        }
    }

    // https://html.spec.whatwg.org/multipage/structured-data.html#transfer-steps
    fn transfer_steps(self, cx: &BrandedCallContext<'_>, data_holder: &mut TransferDataWriter) -> WebIdlResult<()> {
        match self {
            Self::MessagePort(port) => MessagePort::transfer_steps(&port, cx, data_holder),
            Self::ReadableStream(stream) => ReadableStream::transfer_steps(&stream, cx, data_holder),
            Self::WritableStream(stream) => WritableStream::transfer_steps(&stream, cx, data_holder),
            Self::TransformStream(stream) => TransformStream::transfer_steps(&stream, cx, data_holder),
            Self::ImageBitmap(image_bitmap) => ImageBitmap::transfer_steps(&image_bitmap, cx, data_holder),
            Self::VideoFrame(frame) => VideoFrame::transfer_steps(&frame, cx, data_holder),
            Self::OffscreenCanvas(offscreen_canvas) => {
                OffscreenCanvas::transfer_steps(&offscreen_canvas, cx, data_holder)
            }
        }
    }
}

/// Web::Bindings::InterfaceName of the interface that the type of a data holder identifies, if it identifies one.
fn transferable_interface_name(transfer_type: TransferType) -> Option<u16> {
    Some(match transfer_type {
        TransferType::MessagePort => MessagePort::INTERFACE_NAME,
        TransferType::ReadableStream => ReadableStream::INTERFACE_NAME,
        TransferType::WritableStream => WritableStream::INTERFACE_NAME,
        TransferType::TransformStream => TransformStream::INTERFACE_NAME,
        TransferType::ImageBitmap => ImageBitmap::INTERFACE_NAME,
        TransferType::VideoFrame => VideoFrame::INTERFACE_NAME,
        TransferType::OffscreenCanvas => OffscreenCanvas::INTERFACE_NAME,
        TransferType::ArrayBuffer | TransferType::ResizableArrayBuffer => return None,
    })
}

/// The wrapper of a new object of `T` in the realm of the data holder, after the transfer-receiving steps of `T`.
fn receive_transferred<T: Transferable>(
    cx: &BrandedCallContext<'_>,
    data_holder: &mut TransferDataReader,
) -> WebIdlResult<Value> {
    with_call_context(cx.vm(), data_holder.realm(), |cx| {
        let object = T::transfer_receiving_steps(cx, data_holder)?;
        Ok(Value::from_object(wrap(cx, object)))
    })
}

/// Error, followed by the native errors of LibJS, in the order of JS_ENUMERATE_NATIVE_ERRORS, which IPC records hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorType {
    Error,
    EvalError,
    InternalError,
    RangeError,
    ReferenceError,
    SyntaxError,
    TypeError,
    URIError,
}

const NATIVE_ERROR_TYPES: [(ErrorType, &str); 7] = [
    (ErrorType::EvalError, "EvalError"),
    (ErrorType::InternalError, "InternalError"),
    (ErrorType::RangeError, "RangeError"),
    (ErrorType::ReferenceError, "ReferenceError"),
    (ErrorType::SyntaxError, "SyntaxError"),
    (ErrorType::TypeError, "TypeError"),
    (ErrorType::URIError, "URIError"),
];

fn error_type_to_name(error_type: ErrorType) -> &'static str {
    if error_type == ErrorType::Error {
        return "Error";
    }
    NATIVE_ERROR_TYPES
        .iter()
        .find(|(native_error_type, _)| *native_error_type == error_type)
        .map(|(_, name)| *name)
        .expect("every error type has a name")
}

fn error_type_from_ipc(raw_error_type: u8) -> Option<ErrorType> {
    Some(match raw_error_type {
        0 => ErrorType::Error,
        1 => ErrorType::EvalError,
        2 => ErrorType::InternalError,
        3 => ErrorType::RangeError,
        4 => ErrorType::ReferenceError,
        5 => ErrorType::SyntaxError,
        6 => ErrorType::TypeError,
        7 => ErrorType::URIError,
        _ => return None,
    })
}

fn error_name_to_type(name: &Utf16String) -> ErrorType {
    NATIVE_ERROR_TYPES
        .iter()
        .find(|(_, native_error_name)| *name == Utf16String::from_utf8(native_error_name))
        .map_or(ErrorType::Error, |(native_error_type, _)| *native_error_type)
}

fn error_kind_of(error_type: ErrorType) -> ErrorKind {
    match error_type {
        ErrorType::Error => ErrorKind::Error,
        ErrorType::EvalError => ErrorKind::EvalError,
        ErrorType::InternalError => ErrorKind::InternalError,
        ErrorType::RangeError => ErrorKind::RangeError,
        ErrorType::ReferenceError => ErrorKind::ReferenceError,
        ErrorType::SyntaxError => ErrorKind::SyntaxError,
        ErrorType::TypeError => ErrorKind::TypeError,
        ErrorType::URIError => ErrorKind::URIError,
    }
}

/// An IPC record holds an error type as its index, and a storage record as its name.
fn encode_error_type(serialized: &StructuredSerializeWriter, error_type: ErrorType) {
    if serialized.serialization_type() == SerializationType::Ipc {
        serialized.encode_u8(error_type as u8);
    } else {
        serialized.encode_utf16_string(&Utf16String::from_utf8(error_type_to_name(error_type)));
    }
}

fn decode_error_type(serialized: &StructuredSerializeReader) -> WebIdlResult<ErrorType> {
    if serialized.serialization_type() == SerializationType::Ipc {
        let decoded = serialized.decode_u8()?;
        return match error_type_from_ipc(decoded) {
            Some(error_type) => Ok(error_type),
            None => Err(data_clone_error_from_serialization_error(
                serialized.realm(),
                "Invalid structured serialize error type",
            )),
        };
    }

    let name = serialized.decode_utf16_string()?;
    Ok(error_name_to_type(&name))
}

/// The typed array constructors, in the order of JS_ENUMERATE_TYPED_ARRAYS.
const TYPED_ARRAY_KINDS: [(TypedArrayKind, &str); 12] = [
    (TypedArrayKind::Uint8Array, "Uint8Array"),
    (TypedArrayKind::Uint8ClampedArray, "Uint8ClampedArray"),
    (TypedArrayKind::Uint16Array, "Uint16Array"),
    (TypedArrayKind::Uint32Array, "Uint32Array"),
    (TypedArrayKind::BigUint64Array, "BigUint64Array"),
    (TypedArrayKind::Int8Array, "Int8Array"),
    (TypedArrayKind::Int16Array, "Int16Array"),
    (TypedArrayKind::Int32Array, "Int32Array"),
    (TypedArrayKind::BigInt64Array, "BigInt64Array"),
    (TypedArrayKind::Float16Array, "Float16Array"),
    (TypedArrayKind::Float32Array, "Float32Array"),
    (TypedArrayKind::Float64Array, "Float64Array"),
];

fn typed_array_name(kind: TypedArrayKind) -> &'static str {
    TYPED_ARRAY_KINDS
        .iter()
        .find(|(typed_array_kind, _)| *typed_array_kind == kind)
        .map(|(_, name)| *name)
        .expect("every typed array kind has a name")
}

fn call_stack_size_exceeded(vm: &Vm) -> Exception {
    match vm.throw_completion::<()>(ErrorKind::InternalError, JsErrorType::CallStackSizeExceeded, &[]) {
        Err(throw) => throw.into(),
        Ok(()) => unreachable!("throwing a completion throws"),
    }
}

/// AllowSharedArrayBuffers of StructuredSerialize.h.
// AD-HOC: Serializing a SharedArrayBuffer is normally gated on the current settings object's
//         cross-origin isolated capability (a Spectre mitigation for data that may reach another
//         agent). SameAgentAlways bypasses that gate for internal clones that never leave the
//         surrounding agent, where the gate's threat model does not apply. Web-visible entry points
//         must use CrossOriginIsolatedOnly.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AllowSharedArrayBuffers {
    CrossOriginIsolatedOnly,
    SameAgentAlways,
}

impl AllowSharedArrayBuffers {
    pub(crate) fn from_abi(value: u8) -> Self {
        match value {
            0 => Self::CrossOriginIsolatedOnly,
            1 => Self::SameAgentAlways,
            _ => unreachable!("LibWeb has no other AllowSharedArrayBuffers"),
        }
    }
}

/// Where the record of a fixed-length SharedArrayBuffer has its [[ArrayBufferData]].
#[repr(u8)]
enum SharedBytes {
    /// A copy in the record, which a receiver uses that cannot share the bytes of the buffer.
    Copied = 0,
    /// In the store that the record names.
    InStore = 1,
    /// In the shared WebAssembly memory that the record names.
    OfWebAssemblyMemory = 2,
}

// The [[AgentCluster]] of a shared buffer's record: the surrounding agent's agent cluster, which deserialization holds
// the target realm's against — so the buffer never leaves the cluster it was created in. A SameAgentAlways clone never
// leaves its agent, and names no cluster.
fn serialize_agent_cluster(
    data_holder: &StructuredSerializeWriter,
    allow_shared_array_buffers: AllowSharedArrayBuffers,
) -> WebIdlResult<()> {
    if allow_shared_array_buffers == AllowSharedArrayBuffers::SameAgentAlways {
        data_holder.encode_bool(false);
        return Ok(());
    }

    let Some(agent_cluster) = current_settings_object_agent_cluster() else {
        return Err(Exception::dom(
            "DataCloneError",
            "Cannot serialize SharedArrayBuffer outside an agent cluster",
        ));
    };
    data_holder.encode_bool(true);
    data_holder.encode_u64(agent_cluster);
    Ok(())
}

fn throw_unless_shared_memory_can_be_serialized(
    allow_shared_array_buffers: AllowSharedArrayBuffers,
) -> WebIdlResult<()> {
    if allow_shared_array_buffers == AllowSharedArrayBuffers::CrossOriginIsolatedOnly
        && !current_settings_object_cross_origin_isolated_capability()
    {
        return Err(Exception::dom(
            "DataCloneError",
            "Cannot serialize SharedArrayBuffer when not cross-origin isolated",
        ));
    }
    Ok(())
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeinternal
fn serialize_array_buffer(
    vm: &Vm,
    data_holder: &StructuredSerializeWriter,
    array_buffer: Gc<ArrayBuffer>,
    for_storage: bool,
    allow_shared_array_buffers: AllowSharedArrayBuffers,
) -> WebIdlResult<()> {
    // 14. Otherwise, if value has an [[ArrayBufferData]] internal slot:

    // 1. If IsSharedArrayBuffer(value) is true:
    if array_buffer.is_shared_array_buffer() {
        // 1. If the current settings object's cross-origin isolated capability is false, then throw a "DataCloneError" DOMException.
        // NOTE: This check is only needed when serializing (and not when deserializing) as the cross-origin isolated capability cannot change
        //       over time and a SharedArrayBuffer cannot leave an agent cluster.
        // AD-HOC: SameAgentAlways clones never leave the surrounding agent, so the gate's threat model does not apply to
        //         them; see AllowSharedArrayBuffers.
        throw_unless_shared_memory_can_be_serialized(allow_shared_array_buffers)?;
        if !array_buffer.is_fixed_length() {
            // 2. If value has an [[ArrayBufferMaxByteLength]] internal slot, then set serialized to { [[Type]]: "GrowableSharedArrayBuffer",
            //           [[ArrayBufferData]]: value.[[ArrayBufferData]], [[ArrayBufferByteLengthData]]: value.[[ArrayBufferByteLengthData]],
            //           [[ArrayBufferMaxByteLength]]: value.[[ArrayBufferMaxByteLength]] }.
            // To share with a same-agent target, stash the source buffer in the side table. The byte copy keeps the
            // wire format self-contained for records that cross a process boundary.
            // AD-HOC: A growable SharedArrayBuffer isn't backed by cross-process shared memory (its storage is
            //         process-local) — so only a same-agent target can share it. A record that crosses a process
            //         boundary hands the peer a copy.
            // FIXME: Share it across processes too: a max-sized shared mapping with a shared length word (#11682).
            data_holder.encode_u8(ValueTag::GrowableSharedArrayBuffer as u8);
            serialize_agent_cluster(data_holder, allow_shared_array_buffers)?;
            data_holder.encode_u32(data_holder.add_shared_array_buffer(array_buffer));
            // AD-HOC: The buffer of a shared WebAssembly memory is the exception. Every agent of the process that has
            //         the memory shares its bytes and its size, so on the messaging path, such a buffer goes by the id
            //         of its memory.
            let web_assembly_memory_id = data_holder.name_web_assembly_memory_of(array_buffer);
            data_holder.encode_bool(web_assembly_memory_id.is_some());
            if let Some(id) = web_assembly_memory_id {
                data_holder.encode_u64(id);
            } else {
                data_holder.encode_bytes(&array_buffer.copy_all_to_byte_buffer());
                data_holder.encode_u64(array_buffer.max_byte_length() as u64);
            }
        } else {
            // 3. Otherwise, set serialized to { [[Type]]: "SharedArrayBuffer", [[ArrayBufferData]]: value.[[ArrayBufferData]],
            //           [[ArrayBufferByteLength]]: value.[[ArrayBufferByteLength]] }.
            // To share (rather than copy) [[ArrayBufferData]] with a target in the same agent, stash the source buffer in
            // the record's side table and encode its index. A record that leaves the agent arrives with an empty side
            // table, and names the store below instead, or falls back to a byte copy.
            data_holder.encode_u8(ValueTag::SharedArrayBuffer as u8);
            serialize_agent_cluster(data_holder, allow_shared_array_buffers)?;
            data_holder.encode_u32(data_holder.add_shared_array_buffer(array_buffer));
            // AD-HOC: On the messaging path, a buffer in a shared store goes by the id of the store, so that an agent on
            //         another thread of this process references the same [[ArrayBufferData]]. The bytes never leave this
            //         process: a receiver in another one is not in the agent cluster, and only gets the id. Without the
            //         messaging path (e.g., serialization for storage) or a store (e.g., a zero-length buffer), fall back
            //         to copying the bytes.
            //         The buffer of a shared WebAssembly memory goes by the id of its memory instead, with its byte
            //         length, as it holds the bytes that the memory had when the buffer was created.
            if let Some(id) = data_holder.name_web_assembly_memory_of(array_buffer) {
                data_holder.encode_u8(SharedBytes::OfWebAssemblyMemory as u8);
                data_holder.encode_u64(id);
                data_holder.encode_u64(array_buffer.byte_length() as u64);
            } else if let Some(id) = data_holder.name_store_of(array_buffer) {
                data_holder.encode_u8(SharedBytes::InStore as u8);
                data_holder.encode_u64(id);
            } else {
                data_holder.encode_u8(SharedBytes::Copied as u8);
                data_holder.encode_bytes(&array_buffer.copy_all_to_byte_buffer());
            }
        }

        // 4. Set sameAgentCluster to true.
        // 29. If forStorage is true and serialized.[[AgentCluster]] is not null, then throw a "DataCloneError" DOMException.
        // NB: A SharedArrayBuffer is the only value whose record is restricted to the same agent cluster, so step 29
        //     throws here, once its record is set.
        if for_storage {
            return Err(Exception::dom(
                "DataCloneError",
                "Cannot serialize SharedArrayBuffer for storage",
            ));
        }
    }
    // 2. Otherwise:
    else {
        // 1. If IsDetachedBuffer(value) is true, then throw a "DataCloneError" DOMException.
        if array_buffer.is_detached() {
            return Err(Exception::dom(
                "DataCloneError",
                "Cannot serialize detached ArrayBuffer",
            ));
        }

        // 2. Let size be value.[[ArrayBufferByteLength]].
        let size = array_buffer.byte_length();

        // 3. Let dataCopy be ? CreateByteDataBlock(size).
        //    NOTE: This can throw a RangeError exception upon allocation failure.
        let data_copy = create_byte_data_block(vm, size, None)?;

        // 4. Perform CopyDataBlockBytes(dataCopy, 0, value.[[ArrayBufferData]], 0, size).
        array_buffer.copy_data_to_block(&data_copy, 0, 0, size);

        // 5. If value has an [[ArrayBufferMaxByteLength]] internal slot, then set serialized to { [[Type]]: "ResizableArrayBuffer",
        //    [[ArrayBufferData]]: dataCopy, [[ArrayBufferByteLength]]: size, [[ArrayBufferMaxByteLength]]: value.[[ArrayBufferMaxByteLength]] }.
        if !array_buffer.is_fixed_length() {
            data_holder.encode_u8(ValueTag::ResizeableArrayBuffer as u8);
            data_holder.encode_bytes(&data_copy.copy_to_byte_buffer(0, size));
            data_holder.encode_u64(array_buffer.max_byte_length() as u64);
        }
        // 6. Otherwise, set serialized to { [[Type]]: "ArrayBuffer", [[ArrayBufferData]]: dataCopy, [[ArrayBufferByteLength]]: size }.
        else {
            data_holder.encode_u8(ValueTag::ArrayBuffer as u8);
            data_holder.encode_bytes(&data_copy.copy_to_byte_buffer(0, size));
        }
    }
    Ok(())
}

/// A view of an ArrayBuffer: a typed array or a DataView.
#[derive(Clone, Copy)]
enum ViewType {
    TypedArray(Gc<TypedArrayBase>),
    DataView(Gc<DataView>),
}

fn serialize_byte_length(data_holder: &StructuredSerializeWriter, byte_length: ByteLength) {
    assert!(!byte_length.is_detached());

    data_holder.encode_bool(byte_length.is_auto());
    if !byte_length.is_auto() {
        data_holder.encode_u64(byte_length.length() as u64);
    }
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeinternal
fn serialize_viewed_array_buffer<'memory>(
    vm: &Vm,
    realm: Option<Gc<Realm>>,
    data_holder: &StructuredSerializeWriter<'memory>,
    view: ViewType,
    for_storage: bool,
    memory: &SerializationMemory<'memory>,
    allow_shared_array_buffers: AllowSharedArrayBuffers,
) -> WebIdlResult<()> {
    // 15. Otherwise, if value has a [[ViewedArrayBuffer]] internal slot:

    // 1. If IsArrayBufferViewOutOfBounds(value) is true, then throw a "DataCloneError" DOMException.
    match view {
        ViewType::DataView(data_view) => {
            let view_record = make_data_view_with_buffer_witness_record(data_view, ArrayBufferOrder::SeqCst);
            if is_view_out_of_bounds(&view_record) {
                return Err(Exception::Dom(
                    "DataCloneError",
                    JsErrorType::BufferOutOfBounds.message(&[&"DataView"]),
                ));
            }
        }
        ViewType::TypedArray(typed_array) => {
            let typed_array_record =
                make_typed_array_with_buffer_witness_record(&typed_array, ArrayBufferOrder::SeqCst);
            if is_typed_array_out_of_bounds(&typed_array_record) {
                return Err(Exception::Dom(
                    "DataCloneError",
                    JsErrorType::BufferOutOfBounds.message(&[&"TypedArray"]),
                ));
            }
        }
    }

    // 2. Let buffer be the value of value's [[ViewedArrayBuffer]] internal slot.
    let buffer = Value::from_object(match view {
        ViewType::DataView(data_view) => data_view.viewed_array_buffer(),
        ViewType::TypedArray(typed_array) => typed_array.viewed_array_buffer(),
    });

    // 4. Assert: bufferSerialized.[[Type]] is "ArrayBuffer", "ResizableArrayBuffer", "SharedArrayBuffer", or "GrowableSharedArrayBuffer".
    // NB: buffer is an ArrayBuffer, which serializes to one of those, or to a reference to an earlier one.

    match view {
        // 5. If value has a [[DataView]] internal slot, then set serialized to { [[Type]]: "ArrayBufferView", [[Constructor]]: "DataView",
        //    [[ArrayBufferSerialized]]: bufferSerialized, [[ByteLength]]: value.[[ByteLength]], [[ByteOffset]]: value.[[ByteOffset]] }.
        ViewType::DataView(data_view) => {
            data_holder.encode_u8(ValueTag::ArrayBufferView as u8);
            // 3. Let bufferSerialized be ? StructuredSerializeInternal(buffer, forStorage, memory).
            structured_serialize_internal(
                vm,
                realm,
                data_holder,
                buffer,
                for_storage,
                memory,
                allow_shared_array_buffers,
            )?; // [[ArrayBufferSerialized]]
            data_holder.encode_utf16_string(&Utf16String::from_utf8("DataView")); // [[Constructor]]
            serialize_byte_length(data_holder, data_view.byte_length());
            data_holder.encode_u64(data_view.byte_offset() as u64);
        }
        // 6. Otherwise:
        ViewType::TypedArray(typed_array) => {
            // 1. Assert: value has a [[TypedArrayName]] internal slot.
            //    NOTE: Handled by the ViewType of the view.
            // 2. Set serialized to { [[Type]]: "ArrayBufferView", [[Constructor]]: value.[[TypedArrayName]],
            //    [[ArrayBufferSerialized]]: bufferSerialized, [[ByteLength]]: value.[[ByteLength]],
            //    [[ByteOffset]]: value.[[ByteOffset]], [[ArrayLength]]: value.[[ArrayLength]] }.
            data_holder.encode_u8(ValueTag::ArrayBufferView as u8);
            structured_serialize_internal(
                vm,
                realm,
                data_holder,
                buffer,
                for_storage,
                memory,
                allow_shared_array_buffers,
            )?; // [[ArrayBufferSerialized]]
            data_holder.encode_utf16_string(&Utf16String::from_utf8(typed_array_name(typed_array.kind()))); // [[Constructor]]
            serialize_byte_length(data_holder, typed_array.byte_length());
            data_holder.encode_u64(typed_array.byte_offset() as u64);
            serialize_byte_length(data_holder, typed_array.array_length());
        }
    }

    Ok(())
}

// AD-HOC: A handle that a content script has for an object of the page is a Proxy, which the spec refuses. The page's
//         object is serialized in its place, unless the extension was unloaded since. A view from XPCNativeWrapper stays
//         as it is, since its object has properties that it hides.
fn value_to_serialize(vm: &Vm, realm: Option<Gc<Realm>>, mut value: Value) -> WebIdlResult<Value> {
    if let Some(page_object) = page_object_of_handle(value) {
        check_page_access(vm, value.as_object().shape().realm())?;
        if page_object_of_view(value).is_some_and(|object| !object.is::<ArrayBuffer>()) {
            return Ok(value);
        }
        value = page_object;
    }
    // The transfer list and the message can name the same transferable through wrappers of different worlds.
    if let Some(realm) = realm
        && value.is_object()
        && value.as_object().is_platform_object()
        && is_of_another_world(vm, realm, value.as_object().shape().realm())
        && TransferablePlatformObject::from_object(value.as_object()).is_some()
        && let Some(wrapper) = same_platform_object_in_realm(vm, realm, value.as_object())
    {
        return Ok(Value::from_object(wrapper));
    }
    Ok(value)
}

/// The data property of the object or of its prototypes, read without running script of the page.
fn data_property_without_script(vm: &Vm, object: Gc<Object>, key: &PropertyKey) -> ThrowCompletionOr<Option<Value>> {
    let mut holder = Some(object);
    while let Some(object) = holder.filter(|object| !object.is::<ProxyObject>()) {
        if let Some(descriptor) = object.internal_get_own_property(vm, key)? {
            return Ok(descriptor.value);
        }
        holder = object.internal_get_prototype_of(vm)?;
    }
    Ok(None)
}

// Serializing and deserializing are each two passes:
// 1. Fill up the memory with all the values, but without translating references
// 2. Translate all the references into the appropriate form
pub(crate) struct Serializer<'a, 'vm, 'memory> {
    vm: &'vm Vm,
    // NB: The current realm, which a serialization outside of any script has none of.
    realm: Option<Gc<Realm>>,
    serialized: &'a StructuredSerializeWriter<'memory>,
    memory: &'a SerializationMemory<'memory>, // JS value -> index
    local: Option<&'a dyn Fn(Value) -> WebIdlResult<u32>>,
    for_storage: bool,
    allow_shared_array_buffers: AllowSharedArrayBuffers,
}

impl<'memory> Serializer<'_, '_, 'memory> {
    fn uncloneable(&self, value: Value, message: &str) -> Exception {
        match self.serialized.uncloneable {
            Some(error) => error(value),
            None => Exception::dom("DataCloneError", message),
        }
    }

    /// The record that the serialization writes.
    pub(crate) fn serialized(&self) -> &StructuredSerializeWriter<'memory> {
        self.serialized
    }

    // AD-HOC: The record of a shared WebAssembly memory, which the serialization steps of a Memory object write. A
    //         Memory object shares memory as a SharedArrayBuffer does, so its record requires the cross-origin isolated
    //         capability and has an [[AgentCluster]] as the record of one. It names the memory by its id, which every
    //         agent of the process finds the memory by.
    pub(crate) fn serialize_shared_web_assembly_memory(&self, id: u64, buffer: Gc<ArrayBuffer>) -> WebIdlResult<()> {
        throw_unless_shared_memory_can_be_serialized(self.allow_shared_array_buffers)?;
        serialize_agent_cluster(self.serialized, self.allow_shared_array_buffers)?;
        // NB: A message keeps the memory alive. Any other record keeps the buffer of the memory in its side table, and
        //     the buffer keeps the memory.
        if self.serialized.name_web_assembly_memory_of(buffer).is_none() {
            self.serialized.add_shared_array_buffer(buffer);
        }
        self.serialized.encode_u64(id);
        Ok(())
    }

    pub(crate) fn serialize(&self, value: Value) -> WebIdlResult<()> {
        self.serialize_resolved(value_to_serialize(self.vm, self.realm, value)?)
    }

    // https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeinternal
    fn serialize_resolved(&self, value: Value) -> WebIdlResult<()> {
        let vm = self.vm;
        if vm.did_reach_stack_space_limit() {
            return Err(call_stack_size_exceeded(vm));
        }

        let serialized = self.serialized;

        // 1. If memory was not supplied, let memory be an empty map.
        // NB: Every caller supplies memory.

        // 2. If memory[value] exists, then return memory[value].
        if let Some(index) = self.memory.get(value) {
            self.encode_tag(ValueTag::ObjectReference);
            serialized.encode_u32(index);
            return Ok(());
        }

        if let Some(local) = self.local
            && value.is_object()
            && (value.is_function() || (value.as_object().is_platform_object() && !is_blob(value.as_object())))
        {
            let index = local(value)?;
            serialized.encode_u8(LOCAL_OBJECT);
            serialized.encode_u32(index);
            self.memory.set(value, self.memory.size());
            return Ok(());
        }

        // 3. Let deep be false.
        let mut deep = false;

        // 4. Let sameAgentCluster be false.
        // NB: Only a SharedArrayBuffer restricts its record to the same agent cluster, which its branch handles.

        // 5. If value is undefined, null, a Boolean, a Number, a BigInt, or a String, then return { [[Type]]: "primitive", [[Value]]: value }.
        let mut return_primitive_type = true;

        if value.is_undefined() {
            self.encode_tag(ValueTag::UndefinedPrimitive);
        } else if value.is_null() {
            self.encode_tag(ValueTag::NullPrimitive);
        } else if value.is_boolean() {
            self.encode_tag(ValueTag::BooleanPrimitive);
            serialized.encode_bool(value.as_bool());
        } else if value.is_int32() {
            self.encode_tag(ValueTag::Int32Primitive);
            serialized.encode_i32(value.as_i32());
        } else if value.is_number() {
            self.encode_tag(ValueTag::NumberPrimitive);
            serialized.encode_f64(value.as_f64());
        } else if value.is_bigint() {
            self.encode_tag(ValueTag::BigIntPrimitive);
            serialized.encode_big_int(value.as_bigint());
        } else if value.is_string() {
            self.encode_tag(ValueTag::StringPrimitive);
            serialized.encode_utf16_string(&value.as_string().utf16_string());
        } else {
            return_primitive_type = false;
        }

        if return_primitive_type {
            return Ok(());
        }

        // 6. If value is a Symbol, then throw a "DataCloneError" DOMException.
        if value.is_symbol() {
            return Err(self.uncloneable(value, "Cannot serialize Symbol"));
        }

        // 7. Let serialized be an uninitialized value.
        // NOTE: We created the serialized value above.
        if value.is_object() {
            // NB: A view has the internal slots of its object.
            let object = page_object_of_view(value).unwrap_or_else(|| value.as_object());

            // 8. If value has a [[BooleanData]] internal slot, then set serialized to { [[Type]]: "Boolean", [[BooleanData]]: value.[[BooleanData]] }.
            if let Some(boolean_object) = object.downcast::<BooleanObject>() {
                self.encode_tag(ValueTag::BooleanObject);
                serialized.encode_bool(boolean_object.boolean());
            }
            // 9. Otherwise, if value has a [[NumberData]] internal slot, then set serialized to { [[Type]]: "Number", [[NumberData]]: value.[[NumberData]] }.
            else if let Some(number_object) = object.downcast::<NumberObject>() {
                self.encode_tag(ValueTag::NumberObject);
                serialized.encode_f64(number_object.number());
            }
            // 10. Otherwise, if value has a [[BigIntData]] internal slot, then set serialized to { [[Type]]: "BigInt", [[BigIntData]]: value.[[BigIntData]] }.
            else if let Some(big_int_object) = object.downcast::<BigIntObject>() {
                self.encode_tag(ValueTag::BigIntObject);
                serialized.encode_big_int(big_int_object.bigint());
            }
            // 11. Otherwise, if value has a [[StringData]] internal slot, then set serialized to { [[Type]]: "String", [[StringData]]: value.[[StringData]] }.
            else if let Some(string_object) = object.downcast::<StringObject>() {
                self.encode_tag(ValueTag::StringObject);
                serialized.encode_utf16_string(&string_object.primitive_string().utf16_string());
            }
            // 12. Otherwise, if value has a [[DateValue]] internal slot, then set serialized to { [[Type]]: "Date", [[DateValue]]: value.[[DateValue]] }.
            else if let Some(date) = object.downcast::<Date>() {
                self.encode_tag(ValueTag::DateObject);
                serialized.encode_f64(date.date_value());
            }
            // 13. Otherwise, if value has a [[RegExpMatcher]] internal slot, then set serialized to
            //     { [[Type]]: "RegExp", [[RegExpMatcher]]: value.[[RegExpMatcher]], [[OriginalSource]]: value.[[OriginalSource]],
            //       [[OriginalFlags]]: value.[[OriginalFlags]] }.
            else if let Some(reg_exp_object) = object.downcast::<RegExpObject>() {
                // NOTE: ECMAScriptRegex is perfectly happy to be reconstructed with just the source+flags.
                //       In the future, we could optimize the work being done on the deserialize step by serializing
                //       more of the internal state (the [[RegExpMatcher]] internal slot).
                self.encode_tag(ValueTag::RegExpObject);
                serialized.encode_utf16_string(&reg_exp_object.pattern());
                serialized.encode_utf16_string(&reg_exp_object.flags());
            }
            // 14. Otherwise, if value has an [[ArrayBufferData]] internal slot:
            else if let Some(array_buffer) = object.downcast::<ArrayBuffer>() {
                if let Some(error) = serialized.uncloneable
                    && (array_buffer.is_shared_array_buffer() || array_buffer.is_detached())
                {
                    return Err(error(value));
                }
                serialize_array_buffer(
                    vm,
                    serialized,
                    array_buffer,
                    self.for_storage,
                    self.allow_shared_array_buffers,
                )?;
            }
            // 15. Otherwise, if value has a [[ViewedArrayBuffer]] internal slot:
            else if let Some(typed_array_base) = object.downcast::<TypedArrayBase>() {
                serialize_viewed_array_buffer(
                    vm,
                    self.realm,
                    serialized,
                    ViewType::TypedArray(typed_array_base),
                    self.for_storage,
                    self.memory,
                    self.allow_shared_array_buffers,
                )?;
            } else if let Some(data_view) = object.downcast::<DataView>() {
                serialize_viewed_array_buffer(
                    vm,
                    self.realm,
                    serialized,
                    ViewType::DataView(data_view),
                    self.for_storage,
                    self.memory,
                    self.allow_shared_array_buffers,
                )?;
            }
            // 16. Otherwise, if value has a [[MapData]] internal slot:
            else if object.downcast::<Map>().is_some() {
                // 1. Set serialized to { [[Type]]: "Map", [[MapData]]: a new empty List }.
                self.encode_tag(ValueTag::MapObject);

                // 2. Set deep to true.
                deep = true;
            }
            // 17. Otherwise, if value has a [[SetData]] internal slot:
            else if object.downcast::<Set>().is_some() {
                // 1. Set serialized to { [[Type]]: "Set", [[SetData]]: a new empty List }.
                self.encode_tag(ValueTag::SetObject);

                // 2. Set deep to true.
                deep = true;
            }
            // 18. Otherwise, if value has an [[ErrorData]] internal slot and value is not a platform object:
            else if object.downcast::<libjs_rust::api::Error>().is_some() && !object.is_platform_object() {
                // 1. Let name be ? Get(value, "name").
                let is_view = page_object_of_view(value).is_some();
                let name = if is_view {
                    data_property_without_script(vm, object, &NAMES.name)?.unwrap_or(Value::UNDEFINED)
                } else {
                    object.get(vm, &NAMES.name)?
                };
                // NB: Converting an object to a string can run script of the page.
                let is_visible = |value: &Value| !is_view || !value.is_object();

                // 2. If name is not one of "Error", "EvalError", "RangeError", "ReferenceError", "SyntaxError", "TypeError", or "URIError", then set name to "Error".
                let mut error_type = ErrorType::Error;
                if name.is_string() {
                    error_type = error_name_to_type(&name.as_string().utf16_string());
                }
                // NB: InternalError is a native error of LibJS, but it is not one of those names.
                if error_type == ErrorType::InternalError {
                    error_type = ErrorType::Error;
                }

                // 3. Let valueMessageDesc be ? value.[[GetOwnProperty]]("message").
                let value_message_descriptor = object.internal_get_own_property(vm, &NAMES.message)?;

                // 4. Let message be undefined if IsDataDescriptor(valueMessageDesc) is false, and ? ToString(valueMessageDesc.[[Value]]) otherwise.
                let mut message = None;
                if let Some(descriptor) = &value_message_descriptor
                    && descriptor.is_data_descriptor()
                {
                    let value = Some(descriptor.value.unwrap_or(Value::UNDEFINED)).filter(is_visible);
                    message = value.map(|value| value.to_utf16_string(vm)).transpose()?;
                }

                // FIXME: Spec bug - https://github.com/whatwg/html/issues/11321
                // MISSING STEP: Let valueCauseDesc be ? value.[[GetOwnProperty]]("cause").
                let value_cause_descriptor = object.internal_get_own_property(vm, &NAMES.cause)?;

                // MISSING STEP: Let cause be undefined if IsDataDescriptor(valueCauseDesc) is false, and ? ToString(valueCauseDesc.[[Value]]) otherwise.
                let mut cause = None;
                if let Some(descriptor) = &value_cause_descriptor
                    && descriptor.is_data_descriptor()
                {
                    let value = Some(descriptor.value.unwrap_or(Value::UNDEFINED)).filter(is_visible);
                    cause = value.map(|value| value.to_utf16_string(vm)).transpose()?;
                }

                // FIXME: 5. Let stack be an implementation-defined string that represents value.[[Stack]].
                // 6. Set serialized to { [[Type]]: "Error", [[Name]]: name, [[Message]]: message, [[Stack]]: stack }.
                // FIXME: 7. User agents should attach a serialized representation of any interesting accompanying data which are not yet specified to serialized.
                self.encode_tag(ValueTag::ErrorObject);
                encode_error_type(serialized, error_type);
                serialized.encode_optional_utf16_string(message.as_ref());
                serialized.encode_optional_utf16_string(cause.as_ref());
            }
            // 19. Otherwise, if value is an Array exotic object:
            else if object.downcast::<Array>().is_some() {
                // 1. Let valueLenDescriptor be ? OrdinaryGetOwnProperty(value, "length").
                // 2. Let valueLen be valueLenDescriptor.[[Value]].
                // NON-STANDARD: Array objects in LibJS do not have a real length property, so it must be accessed the usual way
                let length = length_of_array_like(vm, &object).must();

                // 3. Set serialized to { [[Type]]: "Array", [[Length]]: valueLen, [[Properties]]: a new empty List }.
                self.encode_tag(ValueTag::ArrayObject);
                serialized.encode_u64(length);

                // 4. Set deep to true.
                deep = true;
            }
            // 20. Otherwise, if value is a platform object that is a serializable object:
            else if let Some(interface_name) = serializable_interface_name(object) {
                // 1. If value has a [[Detached]] internal slot whose value is true, then throw a "DataCloneError" DOMException.
                // NB: The platform objects that have a [[Detached]] internal slot are the transferable objects.
                if TransferablePlatformObject::from_object(object).is_some_and(TransferablePlatformObject::is_detached)
                {
                    return Err(Exception::dom(
                        "DataCloneError",
                        "Cannot serialize a detached platform object",
                    ));
                }

                // 2. Let typeString be the identifier of the primary interface of value.
                // 3. Set serialized to { [[Type]]: typeString }.
                encode_serializable_object_header(serialized, interface_name)?;

                // FIXME: 4. If value's primary interface is decorated with [SameAgentCluster], then set sameAgentCluster to true.

                // 5. Set deep to true.
                deep = true;
            }
            // 21. Otherwise, if value is a platform object, then throw a "DataCloneError" DOMException.
            else if object.is_platform_object() {
                return Err(self.uncloneable(value, "Cannot serialize platform objects"));
            }
            // 22. Otherwise, if IsCallable(value) is true, then throw a "DataCloneError" DOMException.
            else if value.is_function() {
                return Err(self.uncloneable(value, "Cannot serialize functions"));
            }
            // 23. Otherwise, if value has any internal slot other than [[Prototype]], [[Extensible]], or [[PrivateElements]], then throw a "DataCloneError" DOMException.
            else if object.has_internal_slots() {
                return Err(self.uncloneable(value, "Cannot serialize an object with internal slots"));
            }
            // 24. Otherwise, if value is an exotic object and value is not the %Object.prototype% intrinsic object associated with any realm, then throw a "DataCloneError" DOMException.
            // NB: Step 19 serializes an Array, and step 23 throws for every other exotic object but an immutable prototype
            //     exotic object, of which LibJS has only %Object.prototype%, and LibWeb only platform objects.
            // 25. Otherwise:
            else {
                // 1. Set serialized to { [[Type]]: "Object", [[Properties]]: a new empty List }.
                self.encode_tag(ValueTag::Object);

                // 2. Set deep to true.
                deep = true;
            }
        } else {
            // NB: The branches above handle every EcmaScript language value.
            return Err(Exception::dom("DataCloneError", "Cannot serialize an internal value"));
        }

        // 26. If sameAgentCluster is true, then restrict serialized to the same agent cluster; otherwise, set serialized.[[AgentCluster]] to null.
        // NB: The SharedArrayBuffer branch encodes the agent cluster with its record.

        // 27. Set memory[value] to serialized.
        // Nested sub-serialization above may already have claimed earlier ids.
        self.memory.set(value, self.memory.size());

        // 28. If deep is true:
        if deep {
            let object = value.as_object();
            let object_with_slots = page_object_of_view(value).unwrap_or(object);

            // 1. If value has a [[MapData]] internal slot:
            if let Some(map) = object_with_slots.downcast::<Map>() {
                // 1. Let copiedList be a new empty List.
                let copied_list = MarkedVec::with_capacity(vm, map.map_size() * 2);

                // 2. For each Record { [[Key]], [[Value]] } entry of value.[[MapData]]:
                map.for_each_entry(|key, value| {
                    // 1. Let copiedEntry be a new Record { [[Key]]: entry.[[Key]], [[Value]]: entry.[[Value]] }.
                    // 2. If copiedEntry.[[Key]] is not the special value empty, append copiedEntry to copiedList.
                    copied_list.push(key);
                    copied_list.push(value);
                });

                serialized.encode_u64(map.map_size() as u64);

                // 3. For each Record { [[Key]], [[Value]] } entry of copiedList:
                for copied_value in copied_list.values().iter().copied() {
                    // 1. Let serializedKey be ? StructuredSerializeInternal(entry.[[Key]], forStorage, memory).
                    // 2. Let serializedValue be ? StructuredSerializeInternal(entry.[[Value]], forStorage, memory).
                    self.serialize(entry_through_handle(vm, value, copied_value))?;

                    // 3. Append { [[Key]]: serializedKey, [[Value]]: serializedValue } to serialized.[[MapData]].
                }
            }
            // 2. Otherwise, if value has a [[SetData]] internal slot:
            else if let Some(set) = object_with_slots.downcast::<Set>() {
                // 1. Let copiedList be a new empty List.
                let copied_list = MarkedVec::with_capacity(vm, set.set_size());

                // 2. For each entry of value.[[SetData]]:
                set.for_each_value(|entry| {
                    // 1. If entry is not the special value empty, append entry to copiedList.
                    copied_list.push(entry);
                });

                serialized.encode_u64(set.set_size() as u64);

                // 3. For each entry of copiedList:
                for copied_value in copied_list.values().iter().copied() {
                    // 1. Let serializedEntry be ? StructuredSerializeInternal(entry, forStorage, memory).
                    self.serialize(entry_through_handle(vm, value, copied_value))?;

                    // 2. Append serializedEntry to serialized.[[SetData]].
                }
            }
            // 3. Otherwise, if value is a platform object that is a serializable object, then perform the serialization steps for value's primary interface, given value, serialized, and forStorage.
            else if let Some(interface_name) = serializable_interface_name(object) {
                let realm = self.realm.expect("an object is serialized in a realm");
                with_call_context(vm, realm, |cx| {
                    serializable::serialization_steps(
                        interface_name,
                        cx,
                        object,
                        &mut SerializationWriter::new(self),
                        self.for_storage,
                    )
                })?;
            }
            // 4. Otherwise, for each key in ! EnumerableOwnProperties(value, key):
            else {
                let keys = object.enumerable_own_property_names(vm, PropertyKind::Key)?;
                for key in keys.values().iter().copied() {
                    let property_key = PropertyKey::from_value(vm, key).must();

                    // 1. If ! HasOwnProperty(value, key) is true:
                    // 1. Let inputValue be ? value.[[Get]](key, value).
                    let filter = serialized.include_data_property;
                    let input_value = if filter.is_some() {
                        let descriptor = object.internal_get_own_property(vm, &property_key)?;
                        let Some(value) = descriptor.and_then(|d| d.value) else {
                            continue;
                        };
                        value
                    } else if object.has_own_property(vm, &property_key)? {
                        object.get(vm, &property_key)?
                    } else {
                        continue;
                    };

                    // 2. Let outputValue be ? StructuredSerializeInternal(inputValue, forStorage, memory).
                    let input_value = value_to_serialize(vm, self.realm, input_value)?;
                    let object_with_slots = page_object_of_view(input_value).map_or(input_value, Value::from_object);
                    if filter.is_some_and(|include| !include(object_with_slots)) {
                        continue;
                    }
                    self.serialize_resolved(input_value)?;

                    // 3. Append { [[Key]]: key, [[Value]]: outputValue } to serialized.[[Properties]].
                    serialized.encode_utf16_string(&key.as_string().utf16_string());
                }

                self.encode_tag(ValueTag::EndObject);
            }
        }

        // 29. If forStorage is true and serialized.[[AgentCluster]] is not null, then throw a "DataCloneError" DOMException.
        // NB: The SharedArrayBuffer branch throws, once its record is set.

        // 30. Return serialized.
        Ok(())
    }

    fn encode_tag(&self, tag: ValueTag) {
        self.serialized.encode_u8(tag as u8);
    }
}

pub(crate) fn encode_serializable_object_header(
    serialized: &StructuredSerializeWriter,
    interface_name: u16,
) -> WebIdlResult<()> {
    if serialized.serialization_type() == SerializationType::Storage
        && serializable_interface_storage_identifier(interface_name).is_none()
    {
        return Err(Exception::dom(
            "DataCloneError",
            "This interface cannot be serialized for storage",
        ));
    }
    serialized.encode_u8(ValueTag::SerializableObject as u8);
    serialized.encode_interface_name(interface_name);
    if serialized.serialization_type() == SerializationType::Storage {
        serialized.encode_u64(SERIALIZABLE_PAYLOAD_VERSION);
    }
    Ok(())
}

pub(crate) fn decode_serializable_object_header(
    serialized: &StructuredSerializeReader,
    interface_name: u16,
) -> WebIdlResult<()> {
    let tag = serialized.decode_u8()?;
    let name = serialized.decode_interface_name()?;
    if tag != ValueTag::SerializableObject as u8 || name != interface_name {
        return Err(Exception::dom("DataCloneError", "Unexpected serializable object"));
    }
    if serialized.serialization_type() == SerializationType::Storage
        && serialized.decode_u64()? != SERIALIZABLE_PAYLOAD_VERSION
    {
        return Err(Exception::dom(
            "DataCloneError",
            "Unsupported serializable payload version",
        ));
    }
    Ok(())
}

/// A new ArrayBuffer in the realm with a copy of the bytes. If this throws an exception, catch it, and then throw a
/// "DataCloneError" DOMException.
fn array_buffer_from_bytes(
    vm: &Vm,
    realm: Gc<Realm>,
    bytes: &[u8],
    is_shared: ArrayBufferShared,
) -> WebIdlResult<Gc<ArrayBuffer>> {
    ArrayBuffer::try_create_written_by(vm, realm, bytes.len(), is_shared, |data| {
        for (byte, &value) in data.iter_mut().zip(bytes) {
            byte.write(value);
        }
        bytes.len()
    })
    .map_err(|_| data_clone_error_from_serialization_error(realm, "Unable to allocate an ArrayBuffer"))
}

pub(crate) struct Deserializer<'a, 'vm, 'memory> {
    cx: &'a BrandedCallContext<'vm>,
    serialized: &'a StructuredSerializeReader<'a>,
    memory: &'a DeserializationMemory<'memory>,
    local: Option<&'a MarkedVec<'memory, Value>>,
}

impl<'a> Deserializer<'a, '_, '_> {
    /// The record that the deserialization reads.
    pub(crate) fn serialized(&self) -> &'a StructuredSerializeReader<'a> {
        self.serialized
    }
}

impl Deserializer<'_, '_, '_> {
    // https://html.spec.whatwg.org/multipage/structured-data.html#structureddeserialize
    pub(crate) fn deserialize(&self) -> WebIdlResult<Value> {
        self.deserialize_value(self.serialized.decode_u8()?)
    }

    // Step 1 of deserializing a "SharedArrayBuffer" or "GrowableSharedArrayBuffer" record: it names the agent cluster it
    // was serialized in, and a target realm in any other cluster can't have the buffer. A record that names none (a
    // SameAgentAlways clone's) is deserialized in the agent that serialized it. The record of a shared WebAssembly memory
    // has an agent cluster the same way.
    pub(crate) fn deserialize_agent_cluster(&self) -> WebIdlResult<()> {
        if !self.serialized.decode_bool()? {
            return Ok(());
        }
        let agent_cluster = self.serialized.decode_u64()?;
        let target_agent_cluster = realm_agent_cluster(self.cx.realm());
        if target_agent_cluster != Some(agent_cluster) {
            return Err(Exception::dom(
                "DataCloneError",
                "Cannot deserialize SharedArrayBuffer outside its agent cluster",
            ));
        }
        Ok(())
    }

    fn deserialize_byte_length(&self) -> WebIdlResult<ByteLength> {
        let is_auto = self.serialized.decode_bool()?;
        if is_auto {
            return Ok(ByteLength::auto_());
        }

        let length = self.serialized.decode_size()?;
        Ok(ByteLength::from(length))
    }

    // The Object/Array property loop is the only caller allowed to pre-read EndObject.
    fn deserialize_value(&self, raw_tag: u8) -> WebIdlResult<Value> {
        let vm = self.cx.vm();
        if vm.did_reach_stack_space_limit() {
            return Err(call_stack_size_exceeded(vm));
        }

        let realm = self.cx.realm();

        // 1. If memory was not supplied, let memory be an empty map.
        // NB: Every caller supplies memory.

        if raw_tag == LOCAL_OBJECT
            && let Some(local) = self.local
        {
            let index = self.serialized.decode_u32()?;
            let value = local
                .get(index as usize)
                .ok_or_else(|| Exception::dom("DataCloneError", "Invalid local object index"))?;
            self.memory.append(value);
            return Ok(value);
        }

        let Some(tag) = ValueTag::decodable_from(raw_tag, self.serialized.serialization_type()) else {
            return Err(data_clone_error_from_serialization_error(
                realm,
                "Unexpected structured serialize value tag",
            ));
        };

        // 2. If memory[serialized] exists, then return memory[serialized].
        if tag == ValueTag::ObjectReference {
            let index = self.serialized.decode_u32()?;
            if index as usize >= self.memory.size() {
                return Err(data_clone_error_from_serialization_error(
                    realm,
                    "ObjectReference index out of range",
                ));
            }
            return Ok(self.memory.get(index as usize));
        }

        // 5. Let deep be false.
        let mut deep = false;

        // 6. Let value be an uninitialized value.
        let value: Value;

        let mut is_primitive = false;

        let decode_string = || -> WebIdlResult<Gc<PrimitiveString>> {
            let string = self.serialized.decode_utf16_string()?;
            Ok(PrimitiveString::create(vm, string))
        };

        match tag {
            // 3. If serialized.[[Type]] is "primitive", then return serialized.[[Value]].
            ValueTag::UndefinedPrimitive => {
                value = Value::UNDEFINED;
                is_primitive = true;
            }
            ValueTag::NullPrimitive => {
                value = Value::NULL;
                is_primitive = true;
            }
            ValueTag::BooleanPrimitive => {
                value = Value::from_bool(self.serialized.decode_bool()?);
                is_primitive = true;
            }
            ValueTag::Int32Primitive => {
                value = Value::from_i32(self.serialized.decode_i32()?);
                is_primitive = true;
            }
            ValueTag::NumberPrimitive => {
                value = Value::from_f64(self.serialized.decode_f64()?);
                is_primitive = true;
            }
            ValueTag::BigIntPrimitive => {
                value = self.serialized.decode_big_int(vm)?;
                is_primitive = true;
            }
            ValueTag::StringPrimitive => {
                value = Value::from_string(decode_string()?);
                is_primitive = true;
            }

            // 7. If serialized.[[Type]] is "Boolean", then set value to a new Boolean object in targetRealm whose [[BooleanData]] internal slot value is serialized.[[BooleanData]].
            ValueTag::BooleanObject => {
                value = Value::from_object(BooleanObject::create(vm, realm, self.serialized.decode_bool()?));
            }

            // 8. Otherwise, if serialized.[[Type]] is "Number", then set value to a new Number object in targetRealm whose [[NumberData]] internal slot value is serialized.[[NumberData]].
            ValueTag::NumberObject => {
                value = Value::from_object(NumberObject::create(vm, realm, self.serialized.decode_f64()?));
            }

            // 9. Otherwise, if serialized.[[Type]] is "BigInt", then set value to a new BigInt object in targetRealm whose [[BigIntData]] internal slot value is serialized.[[BigIntData]].
            ValueTag::BigIntObject => {
                let big_int = self.serialized.decode_big_int(vm)?.as_bigint();
                value = Value::from_object(BigIntObject::create(vm, realm, big_int));
            }

            // 10. Otherwise, if serialized.[[Type]] is "String", then set value to a new String object in targetRealm whose [[StringData]] internal slot value is serialized.[[StringData]].
            ValueTag::StringObject => {
                let string = decode_string()?;
                value = Value::from_object(StringObject::create(vm, realm, string, realm.string_prototype(vm)));
            }

            // 11. Otherwise, if serialized.[[Type]] is "Date", then set value to a new Date object in targetRealm whose [[DateValue]] internal slot value is serialized.[[DateValue]].
            ValueTag::DateObject => {
                value = Value::from_object(Date::create(vm, realm, self.serialized.decode_f64()?));
            }

            // 12. Otherwise, if serialized.[[Type]] is "RegExp", then set value to a new RegExp object in targetRealm whose [[RegExpMatcher]] internal slot value is serialized.[[RegExpMatcher]],
            //     whose [[OriginalSource]] internal slot value is serialized.[[OriginalSource]], and whose [[OriginalFlags]] internal slot value is serialized.[[OriginalFlags]].
            ValueTag::RegExpObject => {
                let pattern = decode_string()?;
                let flags = decode_string()?;

                let Ok(regexp) = regexp_create(vm, Value::from_string(pattern), Value::from_string(flags)) else {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "Invalid RegExp pattern or flags",
                    ));
                };
                value = Value::from_object(regexp);
            }

            // 13. Otherwise, if serialized.[[Type]] is "SharedArrayBuffer", then set value to a new SharedArrayBuffer object in targetRealm whose [[ArrayBufferData]] internal slot value is serialized.[[ArrayBufferData]] and whose [[ArrayBufferByteLength]] internal slot value is serialized.[[ArrayBufferByteLength]].
            ValueTag::SharedArrayBuffer => 'shared_array_buffer: {
                // 4. If serialized.[[AgentCluster]] is not null and targetRealm's corresponding agent cluster is not serialized.[[AgentCluster]], then throw a "DataCloneError" DOMException.
                // NB: The agent cluster is encoded with the record of a SharedArrayBuffer, the only record restricted to one.
                self.deserialize_agent_cluster()?;

                let side_table_index = self.serialized.decode_u32()?;

                // AD-HOC: A record on the messaging path names the store or the WebAssembly memory, which this agent
                //         shares with the sender.
                let shared_bytes = self.serialized.decode_u8()?;
                if shared_bytes == SharedBytes::InStore as u8 {
                    let id = self.serialized.decode_u64()?;
                    value = self.serialized.array_buffer_from_shared_store(vm, id)?;
                    break 'shared_array_buffer;
                }
                if shared_bytes == SharedBytes::OfWebAssemblyMemory as u8 {
                    let id = self.serialized.decode_u64()?;
                    let byte_length = self.serialized.decode_size()?;
                    value = self
                        .serialized
                        .array_buffer_of_web_assembly_memory(vm, id, Some(byte_length))?;
                    break 'shared_array_buffer;
                }
                if shared_bytes != SharedBytes::Copied as u8 {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "Unknown SharedArrayBuffer record",
                    ));
                }

                let bytes = self.serialized.decode_bytes()?;

                if let Some(array_buffer) = self
                    .serialized
                    .array_buffer_sharing_side_table_entry(vm, side_table_index)?
                {
                    value = Value::from_object(array_buffer);
                    break 'shared_array_buffer;
                }

                // A buffer with no store to share (a zero-length one, e.g.) whose record left the agent arrives with an
                // empty side table, so it's reconstructed from the byte copy.
                value = Value::from_object(array_buffer_from_bytes(vm, realm, bytes, ArrayBufferShared::Yes)?);
            }

            // 14. Otherwise, if serialized.[[Type]] is "GrowableSharedArrayBuffer", then set value to a new SharedArrayBuffer object in targetRealm whose [[ArrayBufferData]] internal slot value is serialized.[[ArrayBufferData]], whose [[ArrayBufferByteLengthData]] internal slot value is serialized.[[ArrayBufferByteLengthData]], and whose [[ArrayBufferMaxByteLength]] internal slot value is serialized.[[ArrayBufferMaxByteLength]].
            ValueTag::GrowableSharedArrayBuffer => 'growable_shared_array_buffer: {
                // 4. If serialized.[[AgentCluster]] is not null and targetRealm's corresponding agent cluster is not serialized.[[AgentCluster]], then throw a "DataCloneError" DOMException.
                // NB: The agent cluster is encoded with the record of a SharedArrayBuffer, the only record restricted to one.
                self.deserialize_agent_cluster()?;

                let side_table_index = self.serialized.decode_u32()?;

                // AD-HOC: A record on the messaging path names the WebAssembly memory, which this agent shares with the
                //         sender.
                let has_web_assembly_memory = self.serialized.decode_bool()?;
                if has_web_assembly_memory {
                    let id = self.serialized.decode_u64()?;
                    value = self.serialized.array_buffer_of_web_assembly_memory(vm, id, None)?;
                    break 'growable_shared_array_buffer;
                }

                let bytes = self.serialized.decode_bytes()?;
                let max_byte_length = self.serialized.decode_size()?;

                if let Some(array_buffer) = self
                    .serialized
                    .array_buffer_sharing_side_table_entry(vm, side_table_index)?
                {
                    value = Value::from_object(array_buffer);
                    break 'growable_shared_array_buffer;
                }

                // NB: Creating a resizable buffer throws a RangeError if its byte length is greater than its max byte length.
                if max_byte_length < bytes.len() {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "ArrayBuffer byte length exceeds its max byte length",
                    ));
                }

                let data = array_buffer_from_bytes(vm, realm, bytes, ArrayBufferShared::Yes)?;
                // NB: A buffer without storage has none that its clones could share once it grows.
                data.try_ensure_capacity(vm, max_byte_length).map_err(|_| {
                    data_clone_error_from_serialization_error(realm, "Unable to allocate an ArrayBuffer")
                })?;
                data.set_max_byte_length(vm, max_byte_length);

                value = Value::from_object(data);
            }

            // 15. Otherwise, if serialized.[[Type]] is "ArrayBuffer", then set value to a new ArrayBuffer object in targetRealm whose [[ArrayBufferData]] internal slot value is serialized.[[ArrayBufferData]], and whose [[ArrayBufferByteLength]] internal slot value is serialized.[[ArrayBufferByteLength]].
            //     If this throws an exception, catch it, and then throw a "DataCloneError" DOMException.
            ValueTag::ArrayBuffer => {
                let bytes = self.serialized.decode_bytes()?;
                value = Value::from_object(array_buffer_from_bytes(vm, realm, bytes, ArrayBufferShared::No)?);
            }

            // 16. Otherwise, if serialized.[[Type]] is "ResizableArrayBuffer", then set value to a new ArrayBuffer object in targetRealm whose [[ArrayBufferData]] internal slot value is serialized.[[ArrayBufferData]], whose [[ArrayBufferByteLength]] internal slot value is serialized.[[ArrayBufferByteLength]], and whose [[ArrayBufferMaxByteLength]] internal slot value is serialized.[[ArrayBufferMaxByteLength]].
            //     If this throws an exception, catch it, and then throw a "DataCloneError" DOMException.
            ValueTag::ResizeableArrayBuffer => {
                let bytes = self.serialized.decode_bytes()?;
                let max_byte_length = self.serialized.decode_size()?;

                // NB: Creating a resizable buffer throws a RangeError if its byte length is greater than its max byte length.
                if max_byte_length < bytes.len() {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "ArrayBuffer byte length exceeds its max byte length",
                    ));
                }

                let data = array_buffer_from_bytes(vm, realm, bytes, ArrayBufferShared::No)?;
                data.set_max_byte_length(vm, max_byte_length);

                value = Value::from_object(data);
            }

            // 17. Otherwise, if serialized.[[Type]] is "ArrayBufferView":
            ValueTag::ArrayBufferView => {
                // 1. Let deserializedArrayBuffer be ? StructuredDeserialize(serialized.[[ArrayBufferSerialized]], targetRealm, memory).
                let array_buffer_value = self.deserialize()?;
                let array_buffer = if array_buffer_value.is_object() {
                    array_buffer_value.as_object().downcast::<ArrayBuffer>()
                } else {
                    None
                };
                let Some(array_buffer) = array_buffer else {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "ArrayBufferView is not backed by an ArrayBuffer",
                    ));
                };

                let constructor_name = self.serialized.decode_utf16_string()?;
                let byte_length = self.deserialize_byte_length()?;
                let byte_offset = self.serialized.decode_size()?;

                let length_fits_buffer = |length: ByteLength, element_size: usize| -> bool {
                    if length.is_auto() {
                        return !array_buffer.is_fixed_length() && byte_offset <= array_buffer.byte_length();
                    }
                    let end = length
                        .length()
                        .checked_mul(element_size)
                        .and_then(|end| end.checked_add(byte_offset));
                    end.is_some_and(|end| end <= array_buffer.byte_length())
                };

                // 2. If serialized.[[Constructor]] is "DataView", then set value to a new DataView object in targetRealm whose [[ViewedArrayBuffer]] internal slot value is deserializedArrayBuffer,
                //    whose [[ByteLength]] internal slot value is serialized.[[ByteLength]], and whose [[ByteOffset]] internal slot value is serialized.[[ByteOffset]].
                if constructor_name == Utf16String::from_utf8("DataView") {
                    if !length_fits_buffer(byte_length, 1) {
                        return Err(data_clone_error_from_serialization_error(
                            realm,
                            "DataView does not fit its ArrayBuffer",
                        ));
                    }
                    value = Value::from_object(DataView::create(vm, realm, array_buffer, byte_length, byte_offset));
                }
                // 3. Otherwise, set value to a new typed array object in targetRealm, using the constructor given by serialized.[[Constructor]], whose [[ViewedArrayBuffer]] internal slot value is
                //    deserializedArrayBuffer, whose [[TypedArrayName]] internal slot value is serialized.[[Constructor]], whose [[ByteLength]] internal slot value is serialized.[[ByteLength]],
                //    whose [[ByteOffset]] internal slot value is serialized.[[ByteOffset]], and whose [[ArrayLength]] internal slot value is serialized.[[ArrayLength]].
                else {
                    let array_length = self.deserialize_byte_length()?;

                    let kind = TYPED_ARRAY_KINDS
                        .iter()
                        .find(|(_, name)| constructor_name == Utf16String::from_utf8(name))
                        .map(|(kind, _)| *kind);

                    let Some(kind) = kind else {
                        return Err(data_clone_error_from_serialization_error(
                            realm,
                            "Unknown ArrayBufferView constructor",
                        ));
                    };

                    let element_size = kind.element_type().size();

                    // Reject combinations a real typed array could not produce.
                    let mut consistent_slots =
                        byte_length.is_auto() == array_length.is_auto() && byte_offset.is_multiple_of(element_size);
                    if consistent_slots && !array_length.is_auto() {
                        let expected_byte_length = array_length.length().checked_mul(element_size);
                        consistent_slots = expected_byte_length == Some(byte_length.length());
                    }
                    if !consistent_slots || !length_fits_buffer(array_length, element_size) {
                        return Err(data_clone_error_from_serialization_error(
                            realm,
                            "ArrayBufferView does not fit its ArrayBuffer",
                        ));
                    }

                    value = Value::from_object(TypedArrayBase::create_from_slots(
                        vm,
                        realm,
                        kind,
                        array_buffer,
                        array_length,
                        byte_length,
                        byte_offset,
                    ));
                }
            }

            // 18. Otherwise, if serialized.[[Type]] is "Map":
            ValueTag::MapObject => {
                // 1. Set value to a new Map object in targetRealm whose [[MapData]] internal slot value is a new empty List.
                value = Value::from_object(Map::create(vm, realm));

                // 2. Set deep to true.
                deep = true;
            }

            // 19. Otherwise, if serialized.[[Type]] is "Set":
            ValueTag::SetObject => {
                // 1. Set value to a new Set object in targetRealm whose [[SetData]] internal slot value is a new empty List.
                value = Value::from_object(Set::create(vm, realm));

                // 2. Set deep to true.
                deep = true;
            }

            // 20. Otherwise, if serialized.[[Type]] is "Array":
            ValueTag::ArrayObject => {
                // 1. Let outputProto be targetRealm.[[Intrinsics]].[[%Array.prototype%]].
                // 2. Set value to ! ArrayCreate(serialized.[[Length]], outputProto).
                let length = self.serialized.decode_u64()?;
                let Ok(array) = Array::create(vm, realm, length, Some(realm.intrinsics().array_prototype(vm))) else {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "Array length out of range",
                    ));
                };
                value = Value::from_object(array);

                // 3. Set deep to true.
                deep = true;
            }

            // 21. Otherwise, if serialized.[[Type]] is "Object":
            ValueTag::Object => {
                // 1. Set value to a new Object in targetRealm.
                value = Value::from_object(Object::create(vm, realm, Some(realm.intrinsics().object_prototype(vm))));

                // 2. Set deep to true.
                deep = true;
            }

            // 22. Otherwise, if serialized.[[Type]] is "Error":
            ValueTag::ErrorObject => {
                // 1. Let prototype be %Error.prototype%.
                // 2. If serialized.[[Name]] is "EvalError", then set prototype to %EvalError.prototype%.
                // 3. If serialized.[[Name]] is "RangeError", then set prototype to %RangeError.prototype%.
                // 4. If serialized.[[Name]] is "ReferenceError", then set prototype to %ReferenceError.prototype%.
                // 5. If serialized.[[Name]] is "SyntaxError", then set prototype to %SyntaxError.prototype%.
                // 6. If serialized.[[Name]] is "TypeError", then set prototype to %TypeError.prototype%.
                // 7. If serialized.[[Name]] is "URIError", then set prototype to %URIError.prototype%.
                // NB: The error created below for the decoded type has that prototype.
                let error_type = decode_error_type(self.serialized)?;

                // 8. Let message be serialized.[[Message]].
                let message = self.serialized.decode_optional_utf16_string()?;

                // FIXME: Spec bug - https://github.com/whatwg/html/issues/11321
                // MISSING STEP: Let cause be serialized.[[Cause]].
                let cause = self.serialized.decode_optional_utf16_string()?;

                // 9. Set value to OrdinaryObjectCreate(prototype, « [[ErrorData]], [[Stack]] »).
                let error = error_kind_of(error_type).create_without_message(vm, realm);

                // 10. Let messageDesc be PropertyDescriptor { [[Value]]: message, [[Writable]]: true, [[Enumerable]]: false, [[Configurable]]: true }.
                // 11. If message is not undefined, then perform ! OrdinaryDefineOwnProperty(value, "message", messageDesc).
                if let Some(message) = message {
                    error.set_message(vm, message);
                }

                // FIXME: 12. Set value.[[Stack]] to serialized.[[Stack]].
                // 13. Any interesting accompanying data attached to serialized should be deserialized and attached to value.
                // MISSING STEP: If cause is not undefined, then perform ! CreateNonEnumerableDataPropertyOrThrow(value, "cause", cause).
                if let Some(cause) = cause {
                    error.create_non_enumerable_data_property_or_throw(
                        vm,
                        &NAMES.cause,
                        Value::from_utf16_string(vm, cause),
                    );
                }

                value = Value::from_object(error);
            }

            // 23. Otherwise:
            _ => {
                if tag != ValueTag::SerializableObject {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "Unexpected structured serialize value tag",
                    ));
                }

                // 1. Let interfaceName be serialized.[[Type]].
                let interface_name = self.serialized.decode_interface_name()?;

                let mut version = None;
                if self.serialized.serialization_type() == SerializationType::Storage {
                    version = Some(self.serialized.decode_u64()?);
                }

                // 2. If the interface identified by interfaceName is not exposed in targetRealm, then throw a "DataCloneError" DOMException.
                if !is_exposed(interface_name, realm) {
                    return Err(Exception::dom("DataCloneError", "Unsupported type"));
                }

                if version.is_some_and(|version| version != SERIALIZABLE_PAYLOAD_VERSION) {
                    return Err(data_clone_error_from_serialization_error(
                        realm,
                        "Unsupported serializable payload version",
                    ));
                }

                // 3. Set value to a new instance of the interface identified by interfaceName, created in targetRealm.
                // 4. Set deep to true.
                // NB: The deserialization steps create the new instance from what they read, so they run here, at the
                //     position in memory that the instance has, rather than in step 25.4.
                let memory_index = self.memory.size();
                self.memory.append(Value::UNDEFINED);
                let value = self.cx.with_brand(|cx| {
                    serializable::deserialization_steps(interface_name, cx, &mut SerializationReader::new(self))
                })?;
                self.memory.set(memory_index, value);
                return Ok(value);
            }
        }

        // 24. Set memory[serialized] to value.
        // IMPLEMENTATION DEFINED: We don't add primitive values to the memory to match the serialization indices (which also doesn't add them)
        if !is_primitive {
            self.memory.append(value);
        }

        // 25. If deep is true:
        if deep {
            // 1. If serialized.[[Type]] is "Map":
            if tag == ValueTag::MapObject {
                let map = value.as_object().downcast::<Map>().expect("value is a Map");
                let length = self.serialized.decode_u64()?;

                // 1. For each Record { [[Key]], [[Value]] } entry of serialized.[[MapData]]:
                for _ in 0..length {
                    // 1. Let deserializedKey be ? StructuredDeserialize(entry.[[Key]], targetRealm, memory).
                    let deserialized_key = self.deserialize()?;

                    // 2. Let deserializedValue be ? StructuredDeserialize(entry.[[Value]], targetRealm, memory).
                    let deserialized_value = self.deserialize()?;

                    // 3. Append { [[Key]]: deserializedKey, [[Value]]: deserializedValue } to value.[[MapData]].
                    map.map_set(vm, deserialized_key, deserialized_value);
                }
            }
            // 2. Otherwise, if serialized.[[Type]] is "Set":
            else if tag == ValueTag::SetObject {
                let set = value.as_object().downcast::<Set>().expect("value is a Set");
                let length = self.serialized.decode_u64()?;

                // 1. For each entry of serialized.[[SetData]]:
                for _ in 0..length {
                    // 1. Let deserializedEntry be ? StructuredDeserialize(entry, targetRealm, memory).
                    let deserialized_entry = self.deserialize()?;

                    // 2. Append deserializedEntry to value.[[SetData]].
                    set.set_add(vm, deserialized_entry);
                }
            }
            // 3. Otherwise, if serialized.[[Type]] is "Array" or "Object":
            else if tag == ValueTag::ArrayObject || tag == ValueTag::Object {
                let object = value.as_object();

                // 1. For each Record { [[Key]], [[Value]] } entry of serialized.[[Properties]]:
                // EndObject ends the list; any other tag begins a property whose value precedes its untagged key.
                loop {
                    let raw_property_tag = self.serialized.decode_u8()?;
                    if raw_property_tag == ValueTag::EndObject as u8 {
                        break;
                    }
                    // 1. Let deserializedValue be ? StructuredDeserialize(entry.[[Value]], targetRealm, memory).
                    let deserialized_value = self.deserialize_value(raw_property_tag)?;
                    let key = self.serialized.decode_utf16_string()?;

                    // 2. Let result be ! CreateDataProperty(value, entry.[[Key]], deserializedValue).
                    let result = object.create_data_property(
                        vm,
                        &PropertyKey::from_utf16_string(&key),
                        deserialized_value,
                        None,
                        None,
                    );

                    // 3. Assert: result is true.
                    // NB: A record that was not serialized from a value, as one read back from storage, can fail here, which throws instead.
                    if !matches!(result, Ok(true)) {
                        return Err(data_clone_error_from_serialization_error(
                            realm,
                            "Invalid serialized property",
                        ));
                    }
                }
            }
            // 4. Otherwise:
            //    1. Perform the appropriate deserialization steps for the interface identified by serialized.[[Type]], given serialized, value, and targetRealm.
            // NB: Step 23 runs the deserialization steps of a platform object.
        }

        // 26. Return value.
        Ok(value)
    }
}

/// An object of a transfer list: an object, or the stored value of one that a member whose bindings brand its script
/// values received.
pub(crate) trait TransferListEntry: Copy {
    fn object(self) -> Gc<Object>;
}

impl TransferListEntry for Gc<Object> {
    fn object(self) -> Gc<Object> {
        self
    }
}

/// NB: The bindings convert each entry of a transfer list to an object, which script of the world of the call passed.
impl TransferListEntry for StoredValue {
    fn object(self) -> Gc<Object> {
        self.raw().as_object()
    }
}

pub(super) fn resolve_transfer_list<'vm>(
    cx: &BrandedCallContext<'vm>,
    transfer_list: &[impl TransferListEntry],
) -> WebIdlResult<MarkedVec<'vm, Gc<Object>>> {
    let vm = cx.vm();
    let objects = MarkedVec::with_capacity(vm, transfer_list.len());
    for entry in transfer_list {
        let value = value_to_serialize(vm, Some(cx.realm()), Value::from_object(entry.object()))?;
        objects.push(value.as_object());
    }
    Ok(objects)
}

pub(crate) fn structured_serialize_with_transfer(
    cx: &BrandedCallContext<'_>,
    value: Value,
    transfer_list: &[impl TransferListEntry],
) -> WebIdlResult<TransferRecordRef> {
    let transfer_list = resolve_transfer_list(cx, transfer_list)?;
    structured_serialize_with_resolved_transfer(cx, value, &transfer_list.values())
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializewithtransfer
pub(super) fn structured_serialize_with_resolved_transfer(
    cx: &BrandedCallContext<'_>,
    value: Value,
    transfer_list: &[Gc<Object>],
) -> WebIdlResult<TransferRecordRef> {
    let vm = cx.vm();

    // 1. Let memory be an empty map.
    let memory = SerializationMemory::new(vm);

    // 2. For each transferable of transferList:
    for &transferable in transfer_list {
        let as_array_buffer = transferable.downcast::<ArrayBuffer>();

        // 1. If transferable has neither an [[ArrayBufferData]] internal slot nor a [[Detached]] internal slot, then throw a "DataCloneError" DOMException.
        // NB: The platform objects that have a [[Detached]] internal slot are the transferable objects.
        if as_array_buffer.is_none() && TransferablePlatformObject::from_object(transferable).is_none() {
            return Err(Exception::dom("DataCloneError", "Cannot transfer type"));
        }

        // 2. If transferable has an [[ArrayBufferData]] internal slot and IsSharedArrayBuffer(transferable) is true, then throw a "DataCloneError" DOMException.
        if as_array_buffer.is_some_and(|array_buffer| array_buffer.is_shared_array_buffer()) {
            return Err(Exception::dom("DataCloneError", "Cannot transfer shared array buffer"));
        }

        let transferable_value = Value::from_object(transferable);

        // 3. If memory[transferable] exists, then throw a "DataCloneError" DOMException.
        if memory.contains(transferable_value) {
            return Err(Exception::dom("DataCloneError", "Cannot transfer value twice"));
        }

        // 4. Set memory[transferable] to { [[Type]]: an uninitialized value, [[AgentCluster]]: null }.
        memory.set(transferable_value, memory.size());
    }

    // 3. Let serialized be ? StructuredSerializeInternal(value, false, memory).
    // NB: The record may leave the process, so it is a message record, which names the stores of its SharedArrayBuffers.
    //     The data holders share the pixels of ImageBitmaps through its shared memory. It carries the immutable bytes
    //     of Blobs, which its routes out of the process copy.
    let serialized = StructuredSerializeWriter::new_for_message_sharing_bytes(vm);
    structured_serialize_internal(
        vm,
        Some(cx.realm()),
        &serialized,
        value,
        false,
        &memory,
        AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
    )?;

    serialized.pin_named_stores();

    // AD-HOC: Gather the pixels of the transferred ImageBitmaps in one buffer of shared memory. Without it, as when there
    //         is not enough memory for it, the pixels travel inline.
    let (image_bitmap_pixels, pixels_shared_memory) =
        gather_image_bitmap_pixels(transfer_list, serialized.next_shared_memory_index());
    if let Some(shared_memory) = pixels_shared_memory {
        serialized.append_shared_memory(shared_memory);
    }

    // 4. Let transferDataHolders be a new empty List.
    let mut transfer_data_holders = Vec::with_capacity(transfer_list.len());

    // 5. For each transferable of transferList:
    for &transferable in transfer_list {
        let array_buffer = transferable.downcast::<ArrayBuffer>();
        let is_detached = array_buffer.is_some_and(|array_buffer| array_buffer.is_detached());
        let platform_object = TransferablePlatformObject::from_object(transferable);

        // 1. If transferable has an [[ArrayBufferData]] internal slot and IsDetachedBuffer(transferable) is true, then throw a "DataCloneError" DOMException.
        if is_detached {
            return Err(Exception::dom("DataCloneError", "Cannot transfer detached buffer"));
        }

        // 2. If transferable has a [[Detached]] internal slot and transferable.[[Detached]] is true, then throw a "DataCloneError" DOMException.
        if platform_object.is_some_and(TransferablePlatformObject::is_detached) {
            return Err(Exception::dom("DataCloneError", "Value already transferred"));
        }

        // 3. Let dataHolder be memory[transferable].
        // IMPLEMENTATION DEFINED: We just create a data holder here, our memory holds indices into the serialized record.
        let data_holder = TransferDataHolder::new();

        // 4. If transferable has an [[ArrayBufferData]] internal slot:
        if let Some(array_buffer) = array_buffer {
            // 1. If transferable has an [[ArrayBufferMaxByteLength]] internal slot:
            let buffer_data = array_buffer.copy_all_to_byte_buffer();

            if !array_buffer.is_fixed_length() {
                // 1. Set dataHolder.[[Type]] to "ResizableArrayBuffer".
                data_holder.encode(&(TransferType::ResizableArrayBuffer as u8));

                // 2. Set dataHolder.[[ArrayBufferData]] to transferable.[[ArrayBufferData]].
                // 3. Set dataHolder.[[ArrayBufferByteLength]] to transferable.[[ArrayBufferByteLength]].
                data_holder.encode(buffer_data.as_slice());

                // 4. Set dataHolder.[[ArrayBufferMaxByteLength]] to transferable.[[ArrayBufferMaxByteLength]].
                data_holder.encode(&array_buffer.max_byte_length());
            }
            // 2. Otherwise:
            else {
                // 1. Set dataHolder.[[Type]] to "ArrayBuffer".
                data_holder.encode(&(TransferType::ArrayBuffer as u8));

                // 2. Set dataHolder.[[ArrayBufferData]] to transferable.[[ArrayBufferData]].
                // 3. Set dataHolder.[[ArrayBufferByteLength]] to transferable.[[ArrayBufferByteLength]].
                data_holder.encode(buffer_data.as_slice());
            }

            // 3. Perform ? DetachArrayBuffer(transferable).
            // NOTE: Specifications can use the [[ArrayBufferDetachKey]] internal slot to prevent ArrayBuffers from being detached. This is used in WebAssembly JavaScript Interface, for example. See: https://html.spec.whatwg.org/multipage/references.html#refsWASMJS
            detach_array_buffer(vm, array_buffer, None)?;
        }
        // 5. Otherwise:
        else {
            // 1. Assert: transferable is a platform object that is a transferable object.
            let platform_object = platform_object.expect("transferable is a transferable object");
            assert!(transferable.is_platform_object());

            // 2. Let interfaceName be the identifier of the primary interface of transferable.
            let interface_name = platform_object.primary_interface();

            // 3. Set dataHolder.[[Type]] to interfaceName.
            data_holder.encode(&(interface_name as u8));

            // FIXME: 4. If transferable's primary interface is decorated with [SameAgentCluster], then restrict dataHolder to the same agent cluster.

            // 5. Perform the appropriate transfer steps for the interface identified by interfaceName, given transferable and dataHolder.
            let append = |bytes| serialized.append_shared_bytes(bytes);
            let mut writer =
                TransferDataWriter::new(&data_holder, cx.realm(), Some(&image_bitmap_pixels)).sharing_bytes(&append);
            with_call_context(vm, cx.realm(), |cx| platform_object.transfer_steps(cx, &mut writer))?;

            // 6. Set transferable.[[Detached]] to true.
            platform_object.set_detached();
        }

        // 6. Append dataHolder to transferDataHolders.
        transfer_data_holders.push(data_holder.finish());
    }

    // 6. Let result be { [[Serialized]]: serialized, [[TransferDataHolders]]: transferDataHolders, [[InterfaceNames]]: an empty ordered set, [[AgentCluster]]: null }.
    let result = TransferRecord::create(
        vm,
        |defer_gc| serialized.finish_message_record(defer_gc),
        transfer_data_holders,
    );

    // FIXME: 7. For each object → record of memory:
    //     1. If object is a platform object, then append record.[[Type]] to result.[[InterfaceNames]].
    //     2. If record.[[AgentCluster]] is not null, then restrict result to the same agent cluster.

    // 8. Return result.
    Ok(result)
}

/// The record that StructuredDeserializeWithTransfer returns,
/// https://html.spec.whatwg.org/multipage/structured-data.html#structureddeserializewithtransfer
pub(crate) struct DeserializedTransferRecord<'vm> {
    /// [[Deserialized]], the deserialized value.
    pub(crate) deserialized: Value,
    /// [[TransferredValues]], the transferred objects in the order of their data holders.
    pub(crate) transferred_values: MarkedVec<'vm, Gc<Object>>,
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structureddeserializewithtransfer
pub(crate) fn structured_deserialize_with_transfer<'vm>(
    cx: &BrandedCallContext<'vm>,
    serialize_with_transfer_result: TransferRecordRef,
) -> WebIdlResult<DeserializedTransferRecord<'vm>> {
    let target_realm = cx.realm();

    // 1. Let memory be an empty map.
    let memory = DeserializationMemory::new(cx.vm());

    // FIXME: 2. If serializeWithTransferResult.[[AgentCluster]] is not null and targetRealm's corresponding agent cluster is not serializeWithTransferResult.[[AgentCluster]], then throw a "DataCloneError" DOMException.
    // FIXME: 3. For each interfaceName of serializeWithTransferResult.[[InterfaceNames]]:
    //     1. If the interface identified by interfaceName is not exposed in targetRealm, then throw a "DataCloneError" DOMException.

    // 4. Let transferredValues be a new empty List.
    let transferred_values = MarkedVec::new(cx.vm());

    // NB: The Blobs that are deserialized take their immutable bytes over from the record, as transferred values take
    //     their data holders, so a Blob with bytes from another process holds them alone and counts them when made.
    let shared_bytes = serialize_with_transfer_result
        .serialized
        .borrow_mut(cx.vm())
        .as_mut()
        .map(|record| core::mem::take(&mut record.shared_bytes))
        .unwrap_or_default();

    let serialized = serialize_with_transfer_result.serialized.borrow();
    let serialized = serialized
        .as_ref()
        .ok_or_else(|| Exception::dom("DataCloneError", "Empty transfer record"))?;
    let shared_pixels = SharedPixelBuffers::new(&serialized.shared_memory);
    let serialized = StructuredSerializeReader::new_message_sharing_bytes(target_realm, serialized, shared_bytes);

    // 5. For each transferDataHolder of serializeWithTransferResult.[[TransferDataHolders]]:
    let transfer_data_holders = core::mem::take(&mut *serialize_with_transfer_result.data_holders.borrow_mut());
    for mut transfer_data_holder in transfer_data_holders {
        // NB: The transfer writes no empty data holder.
        if transfer_data_holder.bytes.is_empty() {
            return Err(Exception::dom("DataCloneError", "Empty transfer data holder"));
        }
        let mut data_holder = TransferDataReader::with_shared_pixels(
            &mut transfer_data_holder,
            target_realm,
            &shared_pixels,
            &serialized,
        );

        // 1. Let value be an uninitialized value.
        let value = structured_deserialize_with_transfer_internal(cx, &mut data_holder)?;

        // 5. Set memory[transferDataHolder] to value.
        memory.append(value);

        // 6. Append value to transferredValues.
        transferred_values.push(value.as_object());
    }

    // 6. Let deserialized be ? StructuredDeserialize(serializeWithTransferResult.[[Serialized]], targetRealm, memory).
    let deserialized = with_temporary_execution_context(target_realm, || {
        structured_deserialize_internal(cx, &serialized, &memory, false)
    })?;

    // 7. Return { [[Deserialized]]: deserialized, [[TransferredValues]]: transferredValues }.
    Ok(DeserializedTransferRecord {
        deserialized,
        transferred_values,
    })
}

// AD-HOC: This non-standard overload is meant to extract just one transferrable value from a serialized transfer record.
//         It's primarily useful for an object's transfer receiving steps to deserialize a nested value.
pub(crate) fn structured_deserialize_with_transfer_internal(
    cx: &BrandedCallContext<'_>,
    data_holder: &mut TransferDataReader,
) -> WebIdlResult<Value> {
    let vm = cx.vm();
    let target_realm = cx.realm();

    let Some(transfer_type) = TransferType::from_u8(data_holder.read()?) else {
        return Err(Exception::dom("DataCloneError", "Unknown type transferred"));
    };

    // 1. Let value be an uninitialized value.
    #[allow(clippy::needless_late_init, reason = "the steps let value be uninitialized first")]
    let value: Value;

    // 2. If transferDataHolder.[[Type]] is "ArrayBuffer", then set value to a new ArrayBuffer object in targetRealm
    //    whose [[ArrayBufferData]] internal slot value is transferDataHolder.[[ArrayBufferData]], and
    //    whose [[ArrayBufferByteLength]] internal slot value is transferDataHolder.[[ArrayBufferByteLength]].
    // NOTE: In cases where the original memory occupied by [[ArrayBufferData]] is accessible during the deserialization,
    //       this step is unlikely to throw an exception, as no new memory needs to be allocated: the memory occupied by
    //       [[ArrayBufferData]] is instead just getting transferred into the new ArrayBuffer. This could be true, for example,
    //       when both the source and target realms are in the same process.
    if transfer_type == TransferType::ArrayBuffer {
        let bytes = data_holder.read_bytes()?;
        value = Value::from_object(array_buffer_from_bytes(vm, target_realm, bytes, ArrayBufferShared::No)?);
    }
    // 3. Otherwise, if transferDataHolder.[[Type]] is "ResizableArrayBuffer", then set value to a new ArrayBuffer object
    //     in targetRealm whose [[ArrayBufferData]] internal slot value is transferDataHolder.[[ArrayBufferData]], whose
    //     [[ArrayBufferByteLength]] internal slot value is transferDataHolder.[[ArrayBufferByteLength]], and whose
    //     [[ArrayBufferMaxByteLength]] internal slot value is transferDataHolder.[[ArrayBufferMaxByteLength]].
    // NOTE: For the same reason as the previous step, this step is also unlikely to throw an exception.
    else if transfer_type == TransferType::ResizableArrayBuffer {
        let bytes = data_holder.read_bytes()?;
        let max_byte_length = data_holder.read::<usize>()?;

        // NB: Creating a resizable buffer throws a RangeError if its byte length is greater than its max byte length.
        if max_byte_length < bytes.len() {
            return Err(Exception::dom(
                "DataCloneError",
                "ArrayBuffer byte length exceeds its max byte length",
            ));
        }

        let data = array_buffer_from_bytes(vm, target_realm, bytes, ArrayBufferShared::No)?;
        data.set_max_byte_length(vm, max_byte_length);

        value = Value::from_object(data);
    }
    // 4. Otherwise:
    else {
        // 1. Let interfaceName be transferDataHolder.[[Type]].
        // NB: Step 3 of StructuredDeserializeWithTransfer checks that every transferred interface is exposed before any
        //     transfer-receiving steps run. The check runs here, per data holder, instead.
        let interface_name = transferable_interface_name(transfer_type).expect("the type names an interface");
        if !is_exposed(interface_name, target_realm) {
            return Err(Exception::dom("DataCloneError", "Unknown type transferred"));
        }

        // 2. Set value to a new instance of the interface identified by interfaceName, created in targetRealm.
        // 3. Perform the appropriate transfer-receiving steps for the interface identified by interfaceName given transferDataHolder and value.
        value = match transfer_type {
            TransferType::MessagePort => receive_transferred::<MessagePort>(cx, data_holder)?,
            TransferType::ReadableStream => receive_transferred::<ReadableStream>(cx, data_holder)?,
            TransferType::WritableStream => receive_transferred::<WritableStream>(cx, data_holder)?,
            TransferType::TransformStream => receive_transferred::<TransformStream>(cx, data_holder)?,
            TransferType::ImageBitmap => receive_transferred::<ImageBitmap>(cx, data_holder)?,
            TransferType::VideoFrame => receive_transferred::<VideoFrame>(cx, data_holder)?,
            TransferType::OffscreenCanvas => receive_transferred::<OffscreenCanvas>(cx, data_holder)?,
            TransferType::ArrayBuffer | TransferType::ResizableArrayBuffer => {
                unreachable!("the type names an interface")
            }
        };
    }

    Ok(value)
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structuredserialize
// AD-HOC: For a message that reaches agents in other processes, which names the stores of its SharedArrayBuffers. The
//         caller finishes the writer into a MessageRecord.
pub(crate) fn structured_serialize_for_message(
    vm: &Vm,
    realm: Gc<Realm>,
    value: Value,
) -> WebIdlResult<StructuredSerializeWriter<'_>> {
    let memory = SerializationMemory::new(vm);
    let serialized = StructuredSerializeWriter::new_for_message(vm);

    // 1. Return ? StructuredSerializeInternal(value, false).
    structured_serialize_internal(
        vm,
        Some(realm),
        &serialized,
        value,
        false,
        &memory,
        AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
    )?;
    serialized.pin_named_stores();
    Ok(serialized)
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structureddeserialize
// NB: In the realm of the call.
pub(crate) fn structured_deserialize_message(
    cx: &BrandedCallContext<'_>,
    serialized: &MessageRecord,
) -> WebIdlResult<Value> {
    let target_realm = cx.realm();
    let serialized = StructuredSerializeReader::new_message(target_realm, serialized);
    let memory = DeserializationMemory::new(cx.vm());
    with_temporary_execution_context(target_realm, || {
        structured_deserialize_internal(cx, &serialized, &memory, false)
    })
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeforstorage
pub(crate) fn structured_serialize_for_storage(cx: &BrandedCallContext<'_>, value: Value) -> WebIdlResult<Vec<u8>> {
    serialize_storage_record(cx, value, None, None)
}

pub(crate) fn serialize_storage_record(
    cx: &BrandedCallContext<'_>,
    value: Value,
    uncloneable: Option<fn(Value) -> Exception>,
    include_data_property: Option<fn(Value) -> bool>,
) -> WebIdlResult<Vec<u8>> {
    let vm = cx.vm();
    let memory = SerializationMemory::new(vm);
    let mut serialized = StructuredSerializeWriter::new(vm, SerializationType::Storage);
    serialized.uncloneable = uncloneable;
    serialized.include_data_property = include_data_property;

    // 1. Return ? StructuredSerializeInternal(value, true).
    structured_serialize_internal(
        vm,
        Some(cx.realm()),
        &serialized,
        value,
        true,
        &memory,
        AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
    )?;
    Ok(serialized.into_storage_bytes())
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structureddeserialize
// NB: The bytes of a storage record, which throws a "DataCloneError" DOMException for bytes after its value, in the realm
//     of the call.
pub(crate) fn structured_deserialize_for_storage(
    cx: &BrandedCallContext<'_>,
    serialized: &[u8],
) -> WebIdlResult<Value> {
    let target_realm = cx.realm();
    let serialized = StructuredSerializeReader::new_storage(target_realm, serialized)?;
    let memory = DeserializationMemory::new(cx.vm());
    with_temporary_execution_context(target_realm, || {
        structured_deserialize_internal(cx, &serialized, &memory, true)
    })
}

// A stack-scoped clone copies a Blob or File like any structured clone, rather than treating it as a reflector.
fn is_blob(object: Gc<Object>) -> bool {
    serializable_interface_name(object)
        .and_then(serializable_interface_storage_identifier)
        .is_some_and(|identifier| matches!(identifier, b"Blob" | b"File"))
}

// Only a synchronous clone can refer to wrappers kept alive on the stack. No storage or IPC record accepts this tag.
const LOCAL_OBJECT: u8 = 0;

pub(crate) fn clone_with_local_objects(
    vm: &Vm,
    source: Gc<Realm>,
    target: Gc<Realm>,
    value: Value,
    wrap: impl Fn(Value) -> WebIdlResult<Value>,
) -> WebIdlResult<Value> {
    let objects = MarkedVec::new(vm);
    let writer = StructuredSerializeWriter::new(vm, SerializationType::Storage);
    Serializer {
        vm,
        realm: Some(source),
        serialized: &writer,
        memory: &SerializationMemory::new(vm),
        for_storage: true,
        allow_shared_array_buffers: AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
        local: Some(&|value| {
            let index =
                u32::try_from(objects.len()).map_err(|_| Exception::dom("DataCloneError", "Too many local objects"))?;
            objects.push(wrap(value)?);
            Ok(index)
        }),
    }
    .serialize(value)?;
    let bytes = writer.into_storage_bytes();
    let reader = StructuredSerializeReader::new_storage(target, &bytes)?;
    with_call_context(vm, target, |cx| {
        with_temporary_execution_context(target, || {
            Deserializer {
                cx,
                serialized: &reader,
                memory: &DeserializationMemory::new(vm),
                local: Some(&objects),
            }
            .deserialize()
        })
    })
}

// https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializeinternal
pub(crate) fn structured_serialize_internal<'memory>(
    vm: &Vm,
    realm: Option<Gc<Realm>>,
    serialized: &StructuredSerializeWriter<'memory>,
    value: Value,
    for_storage: bool,
    memory: &SerializationMemory<'memory>,
    allow_shared_array_buffers: AllowSharedArrayBuffers,
) -> WebIdlResult<()> {
    let serializer = Serializer {
        local: None,
        vm,
        realm,
        serialized,
        memory,
        for_storage,
        allow_shared_array_buffers,
    };
    serializer.serialize(value)
}

pub(crate) fn structured_deserialize_internal(
    cx: &BrandedCallContext<'_>,
    serialized: &StructuredSerializeReader,
    memory: &DeserializationMemory,
    check_fully_consumed: bool,
) -> WebIdlResult<Value> {
    let deserializer = Deserializer {
        cx,
        serialized,
        memory,
        local: None,
    };
    let value = deserializer.deserialize()?;

    // Nested sub-value decodes legitimately stop mid-record.
    if check_fully_consumed && serialized.serialization_type() == SerializationType::Storage && !serialized.is_at_end()
    {
        return Err(data_clone_error_from_serialization_error(
            cx.realm(),
            "Trailing data after structured serialize storage record",
        ));
    }

    Ok(value)
}
