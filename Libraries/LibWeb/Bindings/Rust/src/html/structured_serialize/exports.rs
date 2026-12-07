/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which LibWeb's C++ code runs structured serialization: the functions of
//! Libraries/LibWeb/HTML/StructuredSerialize.h, which keep their C++ signatures for the C++ code that calls them.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, MarkedVec, Object, RawNativeFunctionResult, Realm, ThrowCompletionOr, Value, Vm};
use libwebcommon_rust::html::serialization_records::SerializationType;

use crate::bindings::pending_exception::completed_normally;
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::structured_serialize::cpp::{
    IPCSerializationRecord, ReceivedIPCSerializationRecord, SerializedTransferRecord, StorageSerializationRecord,
    TransferredValues,
};
use crate::html::structured_serialize::memory::{DeserializationMemory, SerializationMemory};
use crate::html::structured_serialize::reader::StructuredSerializeReader;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::structured_serialize::writer::StructuredSerializeWriter;
use crate::html::structured_serialize::{
    AllowSharedArrayBuffers, structured_deserialize_internal, structured_deserialize_with_transfer,
    structured_serialize_internal, structured_serialize_with_transfer,
};

/// The completion of an algorithm, as the entry points return it to C++.
fn completion(cx: &CallContext, result: WebIdlResult<Value>) -> RawNativeFunctionResult {
    let result: ThrowCompletionOr<Value> = result.map_err(|exception| exception.throw(cx));
    RawNativeFunctionResult::from_completion(result)
}

/// StructuredSerializeInternal(value, forStorage) in the current realm, with a new memory.
fn structured_serialize_in_current_realm<'vm>(
    vm: &'vm Vm,
    serialized: &StructuredSerializeWriter<'vm>,
    value: Value,
    for_storage: bool,
    allow_shared_array_buffers: AllowSharedArrayBuffers,
) -> Result<(), RawNativeFunctionResult> {
    let memory = SerializationMemory::new(vm);
    // NB: Code outside of any script serializes values too, with no current realm. An object's exception is created in
    //     its realm then; a Symbol throws too, but only script serializes one.
    let realm = vm
        .current_realm()
        .or_else(|| value.is_object().then(|| value.as_object().shape().realm()));
    structured_serialize_internal(
        vm,
        realm,
        serialized,
        value,
        for_storage,
        &memory,
        allow_shared_array_buffers,
    )
    .map_err(|exception| {
        let cx = CallContext::new(vm, realm.expect("what throws has a realm"));
        completion(&cx, Err(exception))
    })
}

/// StructuredSerialize, which runs in the current realm, into a writer whose IPC record the caller sets.
pub(crate) fn structured_serialize_to_ipc_writer(vm: &Vm, value: Value) -> WebIdlResult<StructuredSerializeWriter<'_>> {
    let serialized = StructuredSerializeWriter::new(vm, SerializationType::Ipc);
    let memory = SerializationMemory::new(vm);
    // NB: See structured_serialize_in_current_realm().
    let realm = vm
        .current_realm()
        .or_else(|| value.is_object().then(|| value.as_object().shape().realm()));
    structured_serialize_internal(
        vm,
        realm,
        &serialized,
        value,
        false,
        &memory,
        AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
    )?;
    Ok(serialized)
}

/// StructuredSerialize, which runs in the current realm, and sets the record.
///
/// # Safety
///
/// The pointer must be a record that C++ lends. The value must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_structured_serialize(
    value: Value,
    allow_shared_array_buffers: u8,
    record: *mut c_void,
) -> RawNativeFunctionResult {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live value, and lends the record.
    let record = unsafe { IPCSerializationRecord::from_raw(record) };
    let serialized = StructuredSerializeWriter::new(vm, SerializationType::Ipc);
    if let Err(result) = structured_serialize_in_current_realm(
        vm,
        &serialized,
        value,
        false,
        AllowSharedArrayBuffers::from_abi(allow_shared_array_buffers),
    ) {
        return result;
    }
    serialized.finish_ipc_record(record);
    RawNativeFunctionResult::from_completion(Ok(Value::UNDEFINED))
}

/// StructuredSerializeForStorage, which runs in the current realm, and sets the record.
///
/// # Safety
///
/// The pointer must be a record that C++ lends. The value must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_structured_serialize_for_storage(
    value: Value,
    record: *mut c_void,
) -> RawNativeFunctionResult {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live value, and lends the record.
    let record = unsafe { StorageSerializationRecord::from_raw(record) };
    let serialized = StructuredSerializeWriter::new(vm, SerializationType::Storage);
    if let Err(result) = structured_serialize_in_current_realm(
        vm,
        &serialized,
        value,
        true,
        AllowSharedArrayBuffers::CrossOriginIsolatedOnly,
    ) {
        return result;
    }
    serialized.finish_storage_record(record);
    RawNativeFunctionResult::from_completion(Ok(Value::UNDEFINED))
}

/// StructuredDeserialize of the IPC record in the realm.
///
/// # Safety
///
/// The pointers must be a live realm and a record that C++ lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_structured_deserialize(
    target_realm: Gc<Realm>,
    record: *const c_void,
) -> RawNativeFunctionResult {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(target_realm.as_ptr().cast()) };
    let cx = CallContext::new(vm, target_realm);
    // SAFETY: The caller lends the record.
    completion(&cx, unsafe { structured_deserialize_ipc_record(&cx, record) })
}

/// StructuredDeserialize of the IPC record in the realm of the call context. The caller runs it in an execution
/// context of the realm.
///
/// # Safety
///
/// `record` must be an HTML::IPCSerializationRecord that stays live for the call.
pub(crate) unsafe fn structured_deserialize_ipc_record(cx: &CallContext, record: *const c_void) -> WebIdlResult<Value> {
    // SAFETY: Guaranteed by the caller.
    let record = unsafe { ReceivedIPCSerializationRecord::from_raw(record) };
    let serialized = StructuredSerializeReader::new_ipc(cx.realm(), record);
    let memory = DeserializationMemory::new(cx.vm());
    structured_deserialize_internal(cx, &serialized, &memory, false)
}

/// StructuredDeserialize of the bytes of a storage record in the realm of the call context, which throws a
/// "DataCloneError" DOMException for bytes after its value. The caller runs it in an execution context of the realm.
pub(crate) fn structured_deserialize_storage_bytes(cx: &CallContext, data: &[u8]) -> WebIdlResult<Value> {
    let serialized = StructuredSerializeReader::new_storage(cx.realm(), data)?;
    let memory = DeserializationMemory::new(cx.vm());
    structured_deserialize_internal(cx, &serialized, &memory, true)
}

/// StructuredDeserialize of the bytes of the storage record in the realm, which throws a "DataCloneError" DOMException
/// for bytes after its value.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_structured_deserialize_for_storage(
    target_realm: Gc<Realm>,
    data: ak::Span<'_, u8>,
) -> RawNativeFunctionResult {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(target_realm.as_ptr().cast()) };
    let cx = CallContext::new(vm, target_realm);
    completion(&cx, structured_deserialize_storage_bytes(&cx, data.as_slice()))
}

/// StructuredSerializeWithTransfer in the realm, whose record the caller owns.
///
/// # Safety
///
/// The pointers must be a live realm and `count` live objects. The value must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_structured_serialize_with_transfer(
    realm: Gc<Realm>,
    value: Value,
    transfer_list: *const *mut c_void,
    count: usize,
    out_record: &mut *mut c_void,
) -> bool {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(realm.as_ptr().cast()) };
    let cx = CallContext::new(vm, realm);
    let transfer_list_values = MarkedVec::with_capacity(vm, count);
    for index in 0..count {
        // SAFETY: The caller passes `count` live objects.
        transfer_list_values.push(unsafe {
            Gc::from_non_null(NonNull::new((*transfer_list.add(index)).cast::<Object>()).expect("C++ passes objects"))
        });
    }
    let result = structured_serialize_with_transfer(&cx, value, &transfer_list_values.values());
    completed_normally(
        &cx,
        result.map(|record| *out_record = TransferRecord::into_cpp(record, vm).into_raw()),
    )
}

/// StructuredDeserializeWithTransfer in the realm, which writes [[Deserialized]] to `out_deserialized`, and appends
/// [[TransferredValues]] to the list.
///
/// # Safety
///
/// The pointers must be a live realm, and a record and a list that C++ lends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_structured_deserialize_with_transfer(
    target_realm: Gc<Realm>,
    record: *mut c_void,
    transferred_values: *mut c_void,
    out_deserialized: &mut u64,
) -> bool {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(target_realm.as_ptr().cast()) };
    let cx = CallContext::new(vm, target_realm);
    // SAFETY: The caller lends the record and the list.
    let (record, transferred_values) = unsafe {
        (
            SerializedTransferRecord::from_raw(record),
            TransferredValues::from_raw(transferred_values),
        )
    };
    let record = TransferRecord::from_cpp(vm, record);
    let result = structured_deserialize_with_transfer(&cx, record);
    TransferRecord::discard(record);
    completed_normally(
        &cx,
        result.map(|deserialize_record| {
            for value in deserialize_record.transferred_values.values().iter() {
                transferred_values.append(*value);
            }
            *out_deserialized = deserialize_record.deserialized.to_raw();
        }),
    )
}

/// # Safety
///
/// The callback must accept the context and an identifier of static storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_serializable_storage_registry(
    context: *mut c_void,
    append: unsafe extern "C" fn(*mut c_void, u16, ak::Span<'static, u8>),
) {
    for entry in super::serializable::STORAGE_INTERFACES {
        // SAFETY: The caller lends its context to its callback.
        unsafe { append(context, entry.interface_name, ak::Span::new(entry.identifier)) };
    }
}
