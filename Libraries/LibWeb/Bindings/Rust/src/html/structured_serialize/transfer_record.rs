/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The result of StructuredSerializeWithTransfer,
//! https://html.spec.whatwg.org/multipage/structured-data.html#structuredserializewithtransfer

use core::cell::RefCell;
use core::ffi::c_void;

use libjs_rust::api::{
    DeferGc, EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, NO_DESCRIPTOR, RawDescriptor, Realm,
    SharedStorePin, Trace, Vm, into_raw_descriptor, lifeline_into_raw_descriptor,
};

use super::cpp::{OwnedSerializedTransferRecord, SerializedTransferRecord, SharedArrayBufferSideTable};
use super::message_record::{MessageRecord, SharedMemory};
use super::transfer_data_holder::TransferPayload;
use crate::file_api::blob::SharedBytes;
use crate::file_api::file_range::FileRange;
use libipc_rust::wire::File;
use libipc_rust::{DecodeError, Decoder, EncodeError, Encoder, MAX_MESSAGE_PAYLOAD_SIZE};
use libjs_rust::api::{AsSharedMemory, lifeline_from_raw_descriptor, owned_from_raw_descriptor, raw_descriptor};

unsafe extern "C" {
    fn web_structured_serialize_validate_shared_memory(descriptor: RawDescriptor, size: usize) -> bool;
    fn web_structured_serialize_transfer_record_create(
        bytes: ak::Span<'_, u8>,
        side_table: *mut c_void,
        descriptors: *const RawDescriptor,
        sizes: *const usize,
        shared_memory_count: usize,
        shared_store_lifeline: RawDescriptor,
        holders: *const *mut c_void,
        holder_count: usize,
    ) -> *mut c_void;
    fn web_structured_serialize_transfer_record_append_shared_blob_bytes(record: *mut c_void, owner: *mut c_void);
    fn web_structured_serialize_transfer_record_append_unreadable_blob_bytes(record: *mut c_void, length: u64);
    fn web_structured_serialize_transfer_record_take(
        record: *mut c_void,
        context: *mut c_void,
        receive: unsafe extern "C" fn(
            *mut c_void,
            ak::Span<'_, u8>,
            *const c_void,
            *const RawDescriptor,
            *const usize,
            usize,
            RawDescriptor,
        ),
        append_holder: unsafe extern "C" fn(*mut c_void, *mut c_void),
        append_shared_bytes: unsafe extern "C" fn(*mut c_void, *mut c_void),
        append_unreadable_bytes: unsafe extern "C" fn(*mut c_void, u64),
    );
}

/// The descriptor as what the record encodes, which takes it over.
fn file_from_raw_descriptor(raw: RawDescriptor) -> File {
    #[cfg(unix)]
    // SAFETY: The caller hands the descriptor over.
    let descriptor = unsafe { std::os::fd::FromRawFd::from_raw_fd(raw) };
    #[cfg(windows)]
    // SAFETY: The caller hands the descriptor over.
    let descriptor = libipc_rust::transport_windows::OwnedDescriptor::from(unsafe {
        <std::os::windows::io::OwnedHandle as std::os::windows::io::FromRawHandle>::from_raw_handle(raw)
    });
    File(descriptor)
}

/// What the bytes of a Blob take in a port message: a flag, then the bytes with their size.
fn encoded_size_of_bytes(length: usize) -> usize {
    length.saturating_add(size_of::<bool>() + size_of::<u32>())
}

/// What the bytes of a Blob that cannot be read take in a port message: a flag, then their length.
const ENCODED_SIZE_OF_UNREADABLE_BYTES: usize = size_of::<bool>() + size_of::<u64>();

/// The least that the bytes take in a port message, which is all that they take unless they are those of a file.
fn least_encoded_size(bytes: &SharedBytes) -> usize {
    match bytes {
        SharedBytes::Memory(bytes) => encoded_size_of_bytes(bytes.as_slice().len()),
        SharedBytes::File(_) => ENCODED_SIZE_OF_UNREADABLE_BYTES,
    }
}

#[derive(Trace)]
pub(crate) struct TransferRecord {
    pub(crate) serialized: GcRefCell<Option<MessageRecord>>,
    #[gc(untraced)]
    pub(crate) data_holders: RefCell<Vec<TransferPayload>>,
}

static TRANSFER_RECORD_CLASS: EmbedderClass<TransferRecord> = EmbedderClass::new("SerializedTransferRecord");

impl EmbedderValue for TransferRecord {
    const CLASS: &'static EmbedderClass<Self> = &TRANSFER_RECORD_CLASS;
}

pub(crate) type TransferRecordRef = Gc<EmbedderCell<TransferRecord>>;

/// A record on its way to a MessagePort, which is plain data that any thread can own: the bytes, the data holders, the
/// shared memory of ImageBitmap pixels, the immutable bytes of Blobs, and the pin of the stores that the bytes name.
#[derive(Default)]
pub(crate) struct PortMessage {
    bytes: Vec<u8>,
    data_holders: Vec<TransferPayload>,
    shared_memory: Vec<SharedMemory>,
    shared_bytes: Vec<SharedBytes>,
    shared_store_pin: Option<SharedStorePin>,
}

impl PortMessage {
    pub(crate) fn encode_into(mut self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(self.bytes.as_slice())?;
        encoder.encode_owned(core::mem::take(&mut self.data_holders))?;
        encoder.encode_size(self.shared_memory.len())?;
        for memory in core::mem::take(&mut self.shared_memory) {
            encoder.encode(&true)?;
            encoder.encode(&(memory.size as u64))?;
            encoder.encode_owned(file_from_raw_descriptor(into_raw_descriptor(memory.descriptor)))?;
        }
        encoder.encode_size(self.shared_bytes.len())?;

        // The bytes of a file that only this process can read leave it as a copy, or as unreadable bytes. A file whose
        // copy would take the message past what IPC carries is not read, and leaves as unreadable bytes too.
        let mut room_for_copies = MAX_MESSAGE_PAYLOAD_SIZE
            .saturating_sub(encoder.encoded_size())
            .saturating_sub(self.shared_bytes.iter().map(least_encoded_size).sum())
            .saturating_sub(size_of::<bool>());
        for bytes in core::mem::take(&mut self.shared_bytes) {
            let bytes = match bytes {
                SharedBytes::File(range) => {
                    let extra_room_for_copy = usize::try_from(range.length())
                        .ok()
                        .map(|length| encoded_size_of_bytes(length).saturating_sub(ENCODED_SIZE_OF_UNREADABLE_BYTES))
                        .filter(|&extra_room| extra_room <= room_for_copies);
                    match extra_room_for_copy {
                        // NB: Only a copy takes the room, so that a file that cannot be read leaves it to those after.
                        Some(extra_room) => match SharedBytes::File(range).leaving_the_process() {
                            copy @ SharedBytes::Memory(_) => {
                                room_for_copies -= extra_room;
                                copy
                            }
                            unreadable => unreadable,
                        },
                        None => SharedBytes::File(FileRange::unreadable(range.length())),
                    }
                }
                bytes => bytes,
            };
            match bytes {
                SharedBytes::Memory(bytes) => {
                    encoder.encode(&true)?;
                    encoder.encode(bytes.as_slice())?;
                }
                SharedBytes::File(range) => {
                    encoder.encode(&false)?;
                    encoder.encode(&range.length())?;
                }
            }
        }
        let shared_store_lifeline = self.shared_store_pin.take().and_then(SharedStorePin::into_lifeline);
        encoder.encode(&shared_store_lifeline.is_some())?;
        if let Some(lifeline) = shared_store_lifeline {
            encoder.encode_owned(file_from_raw_descriptor(lifeline_into_raw_descriptor(lifeline)))?;
        }
        Ok(())
    }

    pub(crate) fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let bytes = decoder.decode::<Vec<u8>>()?;
        let data_holders = decoder.decode::<Vec<TransferPayload>>()?;
        let count = decoder.decode_size()?;
        let mut shared_memory = Vec::new();
        let mut keep_prefix = true;
        for _ in 0..count {
            if !decoder.decode::<bool>()? {
                // Match importing an invalid C++ AnonymousBuffer: its missing descriptor truncates the side table.
                keep_prefix = false;
                continue;
            }
            let size = usize::try_from(decoder.decode::<u64>()?)
                .map_err(|_| DecodeError::InvalidValue("shared memory size does not fit"))?;
            let File(descriptor) = decoder.decode::<File>()?;
            #[cfg(unix)]
            let raw = std::os::fd::IntoRawFd::into_raw_fd(descriptor);
            #[cfg(windows)]
            let raw = std::os::windows::io::IntoRawHandle::into_raw_handle(std::fs::File::from(descriptor));
            // SAFETY: File hands its descriptor over to the shared-memory owner.
            let memory = SharedMemory {
                descriptor: unsafe { owned_from_raw_descriptor(raw) },
                size,
            };
            // The native backing size and seal checks must run before any bitmap or ArrayBuffer can map the claim.
            // SAFETY: The owner keeps the descriptor open for validation.
            if !unsafe {
                web_structured_serialize_validate_shared_memory(
                    raw_descriptor(memory.descriptor.as_shared_memory()),
                    size,
                )
            } {
                return Err(DecodeError::InvalidValue("invalid shared memory backing"));
            }
            if keep_prefix {
                shared_memory.push(memory);
            }
        }
        let shared_bytes_count = decoder.decode_size()?;
        let mut shared_bytes = Vec::new();
        for _ in 0..shared_bytes_count {
            if !decoder.decode::<bool>()? {
                // A Blob's size is a byte position, which slicing it takes as an i64.
                let length = decoder.decode::<u64>()?;
                if i64::try_from(length).is_err() {
                    return Err(DecodeError::InvalidValue("the size of a Blob is too large"));
                }
                shared_bytes.push(SharedBytes::File(FileRange::unreadable(length)));
                continue;
            }
            let size = decoder.decode_size()?;
            let bytes = decoder.read_bytes(size)?;
            shared_bytes.push(
                SharedBytes::copy_of(bytes)
                    .ok_or(DecodeError::InvalidValue("the bytes of a Blob cannot be allocated"))?,
            );
        }
        let shared_store_pin = decoder
            .decode::<bool>()?
            .then(|| decoder.decode::<File>())
            .transpose()?
            .map(|File(descriptor)| {
                #[cfg(unix)]
                let raw = std::os::fd::IntoRawFd::into_raw_fd(descriptor);
                #[cfg(windows)]
                let raw = std::os::windows::io::IntoRawHandle::into_raw_handle(std::fs::File::from(descriptor));
                // SAFETY: File hands its descriptor over to the lifeline.
                SharedStorePin::Lifeline(unsafe { lifeline_from_raw_descriptor(raw) })
            });
        Ok(Self {
            bytes,
            data_holders,
            shared_memory,
            shared_bytes,
            shared_store_pin,
        })
    }
}

impl Drop for PortMessage {
    fn drop(&mut self) {
        if let Some(pin) = self.shared_store_pin.take() {
            pin.release();
        }
    }
}

impl TransferRecord {
    pub(crate) fn discard(record: TransferRecordRef) {
        record.serialized.replace(None);
        record.data_holders.borrow_mut().clear();
    }

    pub(crate) fn create(
        vm: &Vm,
        build: impl FnOnce(&DeferGc<'_>) -> MessageRecord,
        data_holders: Vec<TransferPayload>,
    ) -> TransferRecordRef {
        TRANSFER_RECORD_CLASS.allocate(vm, |defer_gc| Self {
            serialized: GcRefCell::new(Some(build(defer_gc))),
            data_holders: RefCell::new(data_holders),
        })
    }

    /// The record as C++ holds it, which carries the bytes of each Blob: those of a file are read through the realm
    /// first, and go as unreadable bytes if they cannot be.
    pub(crate) fn into_cpp(record: TransferRecordRef, vm: &Vm, realm: Gc<Realm>) -> OwnedSerializedTransferRecord {
        DeferGc::scope(vm, |_defer_gc| {
            let mut message = record.serialized.replace(None).expect("a record is handed over once");
            let shared_bytes: Vec<_> = core::mem::take(&mut message.shared_bytes)
                .into_iter()
                .map(|bytes| bytes.in_memory_or_unreadable(Some(realm)))
                .collect();
            let side_table = SharedArrayBufferSideTable::into_raw(&message.shared_array_buffers);
            let (descriptors, sizes): (Vec<_>, Vec<_>) = core::mem::take(&mut message.shared_memory)
                .into_iter()
                .map(|memory| (into_raw_descriptor(memory.descriptor), memory.size))
                .unzip();
            let shared_store_lifeline = message
                .shared_store_pin
                .take()
                .and_then(SharedStorePin::into_lifeline)
                .map_or(NO_DESCRIPTOR, lifeline_into_raw_descriptor);
            let holders: Vec<_> = record
                .data_holders
                .borrow_mut()
                .drain(..)
                .map(TransferPayload::into_cpp)
                .collect();
            // SAFETY: The call borrows the bytes, and takes the side table and every descriptor and holder.
            let cpp_record = unsafe {
                web_structured_serialize_transfer_record_create(
                    ak::Span::new(&message.bytes),
                    side_table,
                    descriptors.as_ptr(),
                    sizes.as_ptr(),
                    descriptors.len(),
                    shared_store_lifeline,
                    holders.as_ptr(),
                    holders.len(),
                )
            };
            for bytes in shared_bytes {
                match bytes {
                    // SAFETY: The record is live, and the call takes the owner over.
                    SharedBytes::Memory(_) => unsafe {
                        web_structured_serialize_transfer_record_append_shared_blob_bytes(
                            cpp_record,
                            bytes.into_owner(),
                        );
                    },
                    // SAFETY: The record is live.
                    SharedBytes::File(range) => unsafe {
                        web_structured_serialize_transfer_record_append_unreadable_blob_bytes(
                            cpp_record,
                            range.length(),
                        );
                    },
                }
            }
            // SAFETY: C++ hands the record over.
            unsafe { OwnedSerializedTransferRecord::from_raw(cpp_record) }
        })
    }

    /// The IPC encoding of a SerializedTransferRecord, without its same-agent SharedArrayBuffers.
    pub(crate) fn encode_into(record: TransferRecordRef, vm: &Vm, encoder: &mut Encoder) -> Result<(), EncodeError> {
        Self::into_port_message(record, vm).encode_into(encoder)
    }

    /// What of the record can leave the heap of the sender. The side table of same-agent SharedArrayBuffers stays behind,
    /// as the bytes name those by the id of their store too.
    pub(crate) fn into_port_message(record: TransferRecordRef, vm: &Vm) -> PortMessage {
        DeferGc::scope(vm, |_| {
            let mut message = record.serialized.replace(None).expect("a record is handed over once");
            PortMessage {
                bytes: core::mem::take(&mut message.bytes),
                data_holders: core::mem::take(&mut *record.data_holders.borrow_mut()),
                shared_memory: core::mem::take(&mut message.shared_memory),
                shared_bytes: core::mem::take(&mut message.shared_bytes),
                shared_store_pin: message.shared_store_pin.take(),
            }
        })
    }

    /// The record of a message, in the heap of the receiver.
    pub(crate) fn from_port_message(vm: &Vm, mut message: PortMessage) -> TransferRecordRef {
        let holders = core::mem::take(&mut message.data_holders);
        Self::create(
            vm,
            |_| MessageRecord {
                bytes: core::mem::take(&mut message.bytes),
                shared_array_buffers: Vec::new(),
                shared_memory: core::mem::take(&mut message.shared_memory),
                shared_bytes: core::mem::take(&mut message.shared_bytes),
                shared_store_pin: message.shared_store_pin.take(),
            },
            holders,
        )
    }

    pub(crate) fn decode(vm: &Vm, decoder: &mut Decoder<'_>) -> Result<TransferRecordRef, DecodeError> {
        Ok(Self::from_port_message(vm, PortMessage::decode(decoder)?))
    }

    pub(crate) fn from_cpp(vm: &Vm, record: SerializedTransferRecord) -> TransferRecordRef {
        struct Received<'a> {
            defer_gc: &'a DeferGc<'a>,
            message: Option<MessageRecord>,
            holders: Vec<TransferPayload>,
        }

        unsafe extern "C" fn receive(
            context: *mut c_void,
            bytes: ak::Span<'_, u8>,
            side_table: *const c_void,
            descriptors: *const RawDescriptor,
            sizes: *const usize,
            shared_memory_count: usize,
            shared_store_lifeline: RawDescriptor,
        ) {
            // SAFETY: from_cpp() lends the state under its allocation's deferral, and C++ lends every input slice.
            let received = unsafe { &mut *context.cast::<Received<'_>>() };
            #[cfg_attr(
                ladybird_gc_lints,
                expect(gc_container_on_stack, reason = "the collector is deferred while C++ lends them")
            )]
            let mut message = unsafe {
                MessageRecord::received(
                    received.defer_gc,
                    bytes.as_slice(),
                    ak::slice_from_raw_parts(descriptors, shared_memory_count),
                    ak::slice_from_raw_parts(sizes, shared_memory_count),
                    shared_store_lifeline,
                )
            };
            // SAFETY: C++ lends the side table of the record, which keeps its buffers alive.
            if let Some(side_table) = unsafe { SharedArrayBufferSideTable::from_raw(side_table) } {
                message.shared_array_buffers = side_table.buffers().collect();
            }
            received.message = Some(message);
        }

        unsafe extern "C" fn append(context: *mut c_void, holder: *mut c_void) {
            // SAFETY: from_cpp() lends the state, and C++ hands the holder over.
            unsafe {
                (*context.cast::<Received<'_>>())
                    .holders
                    .push(TransferPayload::from_cpp(holder));
            };
        }

        unsafe extern "C" fn append_shared_bytes(context: *mut c_void, owner: *mut c_void) {
            // SAFETY: from_cpp() lends the state.
            let received = unsafe { &mut *context.cast::<Received<'_>>() };
            // SAFETY: C++ hands over the owner of immutable bytes.
            let bytes = unsafe { SharedBytes::from_owner(owner) };
            received
                .message
                .as_mut()
                .expect("C++ hands the record over before its shared bytes")
                .shared_bytes
                .push(bytes);
        }

        unsafe extern "C" fn append_unreadable_bytes(context: *mut c_void, length: u64) {
            // SAFETY: from_cpp() lends the state.
            let received = unsafe { &mut *context.cast::<Received<'_>>() };
            received
                .message
                .as_mut()
                .expect("C++ hands the record over before its shared bytes")
                .shared_bytes
                .push(SharedBytes::File(FileRange::unreadable(length)));
        }

        TRANSFER_RECORD_CLASS.allocate(vm, |defer_gc| {
            let mut received = Received {
                defer_gc,
                message: None,
                holders: Vec::new(),
            };
            // SAFETY: The record and the state are live, and the callbacks receive only the state and the contents.
            unsafe {
                web_structured_serialize_transfer_record_take(
                    record.as_raw(),
                    (&raw mut received).cast(),
                    receive,
                    append,
                    append_shared_bytes,
                    append_unreadable_bytes,
                );
            };
            Self {
                serialized: GcRefCell::new(received.message),
                data_holders: RefCell::new(received.holders),
            }
        })
    }
}
