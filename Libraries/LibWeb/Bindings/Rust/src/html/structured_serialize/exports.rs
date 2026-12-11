/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points through which the rest of the Rust bindings, and LibWeb's C++ code, run structured serialization.

use core::ffi::c_void;

use libjs_rust::api::{Value, Vm};
use libwebcommon_rust::html::serialization_records::SerializationType;

use crate::bindings::WebIdlResult;
use crate::bindings::world::BrandedCallContext;
use crate::html::structured_serialize::cpp::ReceivedIPCSerializationRecord;
use crate::html::structured_serialize::memory::{DeserializationMemory, SerializationMemory};
use crate::html::structured_serialize::reader::StructuredSerializeReader;
use crate::html::structured_serialize::writer::StructuredSerializeWriter;
use crate::html::structured_serialize::{
    AllowSharedArrayBuffers, structured_deserialize_internal, structured_serialize_internal,
};

/// StructuredSerialize, which runs in the current realm, into a writer whose IPC record the caller sets.
pub(crate) fn structured_serialize_to_ipc_writer(vm: &Vm, value: Value) -> WebIdlResult<StructuredSerializeWriter<'_>> {
    let serialized = StructuredSerializeWriter::new(vm, SerializationType::Ipc);
    let memory = SerializationMemory::new(vm);
    // NB: Code outside of any script serializes values too, with no current realm. An object's exception is created in
    //     its realm then; a Symbol throws too, but only script serializes one.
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

/// StructuredDeserialize of the IPC record in the realm of the call context. The caller runs it in an execution
/// context of the realm.
///
/// # Safety
///
/// `record` must be an HTML::IPCSerializationRecord that stays live for the call.
pub(crate) unsafe fn structured_deserialize_ipc_record(
    cx: &BrandedCallContext<'_>,
    record: *const c_void,
) -> WebIdlResult<Value> {
    // SAFETY: Guaranteed by the caller.
    let record = unsafe { ReceivedIPCSerializationRecord::from_raw(record) };
    let serialized = StructuredSerializeReader::new_ipc(cx.realm(), record);
    let memory = DeserializationMemory::new(cx.vm());
    structured_deserialize_internal(cx, &serialized, &memory, false)
}

/// StructuredDeserialize of the bytes of a storage record in the realm of the call context, which throws a
/// "DataCloneError" DOMException for bytes after its value. The caller runs it in an execution context of the realm.
pub(crate) fn structured_deserialize_storage_bytes(cx: &BrandedCallContext<'_>, data: &[u8]) -> WebIdlResult<Value> {
    let serialized = StructuredSerializeReader::new_storage(cx.realm(), data)?;
    let memory = DeserializationMemory::new(cx.vm());
    structured_deserialize_internal(cx, &serialized, &memory, true)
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
