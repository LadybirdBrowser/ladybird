/*
 * Copyright (c) 2022, Daniel Ehrenberg <dan@littledan.dev>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2023, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The record that a structured deserialization reads: the bytes of the values in the format of the record
//! (libwebcommon_rust::html::serialization_records), which C++ lends, and the SharedArrayBuffers that the record shares
//! beside them. What the deserialization reads that the record does not hold throws a "DataCloneError" DOMException in
//! the realm that it creates its values in.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::Arc;

use ak::Utf16String;
use libjs_rust::api::{
    ArrayBuffer, ArrayBufferShared, BigInt, DataBlock, DataBlockStorage, ExternalPrimitiveStorage, ForeignCellSlot,
    GC_PRIMITIVE_STORAGE_NULL_HANDLE, Gc, Realm, SharedBackingStore, Value, Vm,
};
use libwebcommon_rust::html::serialization_records::{DecodeError, RecordDecoder, SerializationType};

use crate::bindings::WebIdlResult;
use crate::file_api::blob::SharedBytes;
use crate::html::structured_serialize::cpp::{
    ReceivedIPCSerializationRecord, data_clone_error_from_serialization_error,
};
use crate::html::structured_serialize::message_record::MessageRecord;
use crate::html::structured_serialize::serializable::{
    is_ipc_interface, serializable_interface_name_from_storage_identifier,
};
use crate::web_assembly::memory::buffer_of_shared_memory;

/// Where the record keeps the SharedArrayBuffers that it shares.
#[derive(Clone, Copy)]
enum SharedArrayBuffers<'a> {
    None,
    /// The side table of a record that C++ lends.
    Lent(ReceivedIPCSerializationRecord<'a>),
    Message(&'a MessageRecord),
}

pub(crate) struct StructuredSerializeReader<'a> {
    decoder: RecordDecoder<'a>,
    realm: Gc<Realm>,
    shared_array_buffers: SharedArrayBuffers<'a>,
    /// The immutable bytes of Blobs that a message carries, by index, until a Blob takes them over.
    shared_bytes: RefCell<Vec<Option<SharedBytes>>>,
}

impl<'a> StructuredSerializeReader<'a> {
    pub(crate) fn new_ipc(realm: Gc<Realm>, record: ReceivedIPCSerializationRecord<'a>) -> Self {
        Self {
            decoder: RecordDecoder::new(SerializationType::Ipc, record.data()).expect("an IPC record has no prologue"),
            realm,
            shared_array_buffers: SharedArrayBuffers::Lent(record),
            shared_bytes: RefCell::default(),
        }
    }

    pub(crate) fn new_message(realm: Gc<Realm>, record: &'a MessageRecord) -> Self {
        Self {
            decoder: RecordDecoder::new(SerializationType::Ipc, &record.bytes).expect("an IPC record has no prologue"),
            realm,
            shared_array_buffers: SharedArrayBuffers::Message(record),
            shared_bytes: RefCell::default(),
        }
    }

    /// The reader of a message whose immutable bytes of Blobs, taken from the record, go to the Blobs it creates.
    pub(crate) fn new_message_sharing_bytes(
        realm: Gc<Realm>,
        record: &'a MessageRecord,
        shared_bytes: Vec<SharedBytes>,
    ) -> Self {
        Self {
            shared_bytes: RefCell::new(shared_bytes.into_iter().map(Some).collect()),
            ..Self::new_message(realm, record)
        }
    }

    /// The reader of the bytes of a storage record, which throws if they do not start with the prologue of the format.
    pub(crate) fn new_storage(realm: Gc<Realm>, data: &'a [u8]) -> WebIdlResult<Self> {
        let decoder = RecordDecoder::new(SerializationType::Storage, data)
            .map_err(|error| data_clone_error_from_serialization_error(realm, error.0))?;
        Ok(Self {
            decoder,
            realm,
            shared_array_buffers: SharedArrayBuffers::None,
            shared_bytes: RefCell::default(),
        })
    }

    /// The realm that the deserialization creates its values in.
    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    pub(crate) fn serialization_type(&self) -> SerializationType {
        self.decoder.serialization_type()
    }

    pub(crate) fn is_at_end(&self) -> bool {
        self.decoder.is_at_end()
    }

    fn decoded<T>(&self, result: Result<T, DecodeError>) -> WebIdlResult<T> {
        result.map_err(|error| data_clone_error_from_serialization_error(self.realm, error.0))
    }

    pub(crate) fn decode_u8(&self) -> WebIdlResult<u8> {
        self.decoded(self.decoder.decode_u8())
    }

    pub(crate) fn decode_bool(&self) -> WebIdlResult<bool> {
        self.decoded(self.decoder.decode_bool())
    }

    pub(crate) fn decode_i32(&self) -> WebIdlResult<i32> {
        self.decoded(self.decoder.decode_i32())
    }

    pub(crate) fn decode_u16(&self) -> WebIdlResult<u16> {
        self.decoded(self.decoder.decode_u16())
    }

    pub(crate) fn decode_u32(&self) -> WebIdlResult<u32> {
        self.decoded(self.decoder.decode_u32())
    }

    pub(crate) fn decode_u64(&self) -> WebIdlResult<u64> {
        self.decoded(self.decoder.decode_u64())
    }

    /// A u64 that is the size of something in memory.
    pub(crate) fn decode_size(&self) -> WebIdlResult<usize> {
        let size = self.decode_u64()?;
        self.decoded(
            usize::try_from(size)
                .map_err(|_| DecodeError("Structured serialize integer does not fit in native integer type")),
        )
    }

    pub(crate) fn decode_i64(&self) -> WebIdlResult<i64> {
        self.decoded(self.decoder.decode_i64())
    }

    pub(crate) fn decode_f64(&self) -> WebIdlResult<f64> {
        self.decoded(self.decoder.decode_f64())
    }

    pub(crate) fn decode_optional_f64(&self) -> WebIdlResult<Option<f64>> {
        if !self.decode_bool()? {
            return Ok(None);
        }
        Ok(Some(self.decode_f64()?))
    }

    pub(crate) fn decode_optional_u64(&self) -> WebIdlResult<Option<u64>> {
        if !self.decode_bool()? {
            return Ok(None);
        }
        Ok(Some(self.decode_u64()?))
    }

    pub(crate) fn decode_utf16_string(&self) -> WebIdlResult<Utf16String> {
        self.decoded(self.decoder.decode_utf16_string()).map(Utf16String::from)
    }

    pub(crate) fn decode_optional_utf16_string(&self) -> WebIdlResult<Option<Utf16String>> {
        if !self.decode_bool()? {
            return Ok(None);
        }
        Ok(Some(self.decode_utf16_string()?))
    }

    pub(crate) fn decode_bytes(&self) -> WebIdlResult<&'a [u8]> {
        self.decoded(self.decoder.decode_bytes())
    }

    /// Bindings::InterfaceName, which a storage record holds as the identifier of the interface. It is the name of a
    /// serializable interface.
    pub(crate) fn decode_interface_name(&self) -> WebIdlResult<u16> {
        let interface_name = match self.serialization_type() {
            SerializationType::Ipc => {
                let interface_name = self.decode_u16()?;
                is_ipc_interface(interface_name).then_some(interface_name)
            }
            SerializationType::Storage => match self.decode_utf16_string()?.as_units() {
                ak::Utf16StringUnits::Ascii(identifier) => {
                    serializable_interface_name_from_storage_identifier(identifier)
                }
                ak::Utf16StringUnits::Latin1(_) | ak::Utf16StringUnits::Utf16(_) => None,
            },
        };
        self.decoded(interface_name.ok_or(DecodeError("Unknown structured serialize interface name")))
    }

    /// A new BigInt with the value that StructuredSerializeWriter::encode_big_int() wrote.
    pub(crate) fn decode_big_int(&self, vm: &Vm) -> WebIdlResult<Value> {
        let (is_negative, magnitude) = self.decoded(self.decoder.decode_big_int())?;
        Ok(Value::from_bigint(BigInt::create_from_magnitude_bytes_be(
            vm,
            is_negative,
            magnitude,
        )))
    }

    /// A new SharedArrayBuffer over the store that `id` names. A store is only found in the process of the agent that
    /// sent the message, as its bytes do not leave that process.
    pub(crate) fn array_buffer_from_shared_store(&self, vm: &Vm, id: u64) -> WebIdlResult<Value> {
        let store = SharedBackingStore::with_id(id).ok_or_else(|| {
            data_clone_error_from_serialization_error(self.realm, "SharedArrayBuffer is out of reach")
        })?;
        Ok(Value::from_object(ArrayBuffer::create_from_shared_store(
            vm, self.realm, store,
        )))
    }

    /// A new SharedArrayBuffer of the shared WebAssembly memory that `id` names: a fixed-length one of the byte length,
    /// or a growable one without. A memory is only found in the process of the agent that sent the message, as its
    /// bytes do not leave that process.
    pub(crate) fn array_buffer_of_web_assembly_memory(
        &self,
        vm: &Vm,
        id: u64,
        fixed_byte_length: Option<usize>,
    ) -> WebIdlResult<Value> {
        buffer_of_shared_memory(vm, self.realm, id, fixed_byte_length)
            .map(Value::from_object)
            .ok_or_else(|| data_clone_error_from_serialization_error(self.realm, "SharedArrayBuffer is out of reach"))
    }

    /// The immutable bytes at the index of those that the message carries, unless a Blob has taken them already.
    pub(crate) fn take_shared_bytes(&self, index: u32) -> Option<SharedBytes> {
        self.shared_bytes.borrow_mut().get_mut(index as usize)?.take()
    }

    /// A new SharedArrayBuffer that shares the storage of the buffer at the index of the record's same-agent side
    /// table, if there is such a buffer, and its storage can be shared. The buffer is growable if the record has a max
    /// byte length. Throws if the lengths in the record are not those of the buffer.
    pub(crate) fn array_buffer_sharing_side_table_entry(
        &self,
        vm: &Vm,
        side_table_index: u32,
        byte_length: usize,
        max_byte_length: Option<usize>,
    ) -> WebIdlResult<Option<Gc<ArrayBuffer>>> {
        let source_buffer = match self.shared_array_buffers {
            SharedArrayBuffers::None => None,
            SharedArrayBuffers::Lent(record) => record.shared_array_buffer(side_table_index),
            SharedArrayBuffers::Message(record) => record.shared_array_buffers.get(side_table_index as usize).copied(),
        };
        let Some(source_buffer) = source_buffer else {
            return Ok(None);
        };
        // NB: A growable buffer may have grown since it was serialized.
        let lengths_match = match max_byte_length {
            None => source_buffer.is_fixed_length() && byte_length == source_buffer.byte_length(),
            Some(max_byte_length) => {
                !source_buffer.is_fixed_length()
                    && byte_length <= source_buffer.byte_length()
                    && max_byte_length == source_buffer.max_byte_length()
            }
        };
        if !lengths_match {
            return Err(data_clone_error_from_serialization_error(
                self.realm,
                "SharedArrayBuffer record does not match its buffer",
            ));
        }
        let Some(array_buffer) =
            array_buffer_sharing_storage_with(vm, self.realm, source_buffer, byte_length, max_byte_length.is_some())
        else {
            return Ok(None);
        };
        if let Some(max_byte_length) = max_byte_length {
            array_buffer.set_max_byte_length(vm, max_byte_length);
        }
        Ok(Some(array_buffer))
    }
}

fn foreign_cell_slot(cell: NonNull<c_void>) -> ForeignCellSlot {
    let slot = ForeignCellSlot::empty();
    // SAFETY: The cell is a live cell of the heap, which the slot then keeps alive.
    unsafe { slot.set(Some(cell)) };
    slot
}

// Returns None when the source storage cannot be aliased, allowing the caller to copy it.
fn array_buffer_sharing_storage_with(
    vm: &Vm,
    realm: Gc<Realm>,
    source_buffer: Gc<ArrayBuffer>,
    byte_length: usize,
    preserve_growability: bool,
) -> Option<Gc<ArrayBuffer>> {
    assert!(source_buffer.is_shared_array_buffer());
    let fixed_byte_length = (!preserve_growability).then_some(byte_length);
    let data_block = source_buffer.with_data_block(|source_block| match &source_block.byte_buffer {
        // Flatten alias chains to the actual owner. Keep this buffer's byte length because the owner's
        // storage may be larger (for example, a fixed-length view of growable WebAssembly.Memory).
        DataBlockStorage::External(external) => Some(DataBlock::external(
            ExternalPrimitiveStorage::new(
                foreign_cell_slot(external.owner()),
                external.handle(),
                fixed_byte_length,
            ),
            ArrayBufferShared::Yes,
        )),

        // AD-HOC: A fixed-length shared block is aliased by referencing the same store, so that the clone can itself be
        //         shared with an agent on another thread.
        DataBlockStorage::Shared(store) => Some(DataBlock::shared(Arc::clone(store))),

        DataBlockStorage::Owned(owned) => {
            // Zero-length buffers have no backing storage to share.
            if owned.handle() == GC_PRIMITIVE_STORAGE_NULL_HANDLE {
                return None;
            }
            // SAFETY: The source buffer is a live cell.
            let owner = unsafe { NonNull::new_unchecked(source_buffer.as_ptr().cast()) };
            Some(DataBlock::external(
                ExternalPrimitiveStorage::new(foreign_cell_slot(owner), owned.handle(), fixed_byte_length),
                ArrayBufferShared::Yes,
            ))
        }

        // A detached block has no storage to share.
        DataBlockStorage::Empty => None,
    })?;
    Some(ArrayBuffer::create_from_data_block(vm, realm, data_block))
}
