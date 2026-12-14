/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ArrayBuffers and SharedArrayBuffers.
//!
//! An ArrayBuffer's bytes live in LibGC's primitive storage, in one of three kinds of storage: storage the buffer owns,
//! storage that a GC cell of the embedder owns (a wasm memory, the channel of an AudioBuffer), and a shared memory
//! object that agents in other processes map too. Storage handles cross as the GCPrimitiveStorageHandle word of
//! LibGC/CAPI.h. Every function here must be called on the thread that runs the VM.

use crate::embedding::abi_types::{JSRealm, cell_from_abi, optional_object_into_abi, vm_from_abi};
use crate::gc::class::{Extends, GcCell};
use crate::layout::cell::Gc;
use crate::layout::host_class::{JSObject, JSVM};
use crate::layout::object::Object;
use crate::runtime::array_buffer::{ArrayBuffer, DataBlockStorage};
use crate::runtime::shared_backing_store::SharedBackingStore;

/// # Safety
///
/// `object` must be the address of a live object.
pub(super) unsafe fn cell_of_class_from_abi<T: GcCell + Extends<Object>>(
    object: *mut JSObject,
    class_name: &str,
) -> Gc<T> {
    // SAFETY: The caller passes a live object.
    unsafe { cell_from_abi::<JSObject>(object) }
        .downcast::<T>()
        .unwrap_or_else(|| panic!("the embedder passes an object of class {class_name}"))
}

/// # Safety
///
/// `buffer` must be the address of a live ArrayBuffer.
unsafe fn array_buffer_from_abi(buffer: *mut JSObject) -> Gc<ArrayBuffer> {
    // SAFETY: The caller guarantees that the pointer is the address of a live object.
    unsafe { cell_of_class_from_abi(buffer, "ArrayBuffer") }
}

/// The id of the store of a SharedArrayBuffer, or 0 if it has none.
///
/// # Safety
///
/// `buffer` must be a live ArrayBuffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_array_buffer_shared_store_id(buffer: *mut JSObject) -> u64 {
    // SAFETY: The caller passes a live ArrayBuffer.
    let buffer = unsafe { array_buffer_from_abi(buffer) };
    buffer.with_data_block(|data_block| match &data_block.byte_buffer {
        DataBlockStorage::Shared(store) => store.id(),
        _ => 0,
    })
}

/// A new SharedArrayBuffer in the realm over the store of this process that `id` names, or null if there is none.
///
/// # Safety
///
/// `vm` and `realm` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_array_buffer_create_from_shared_store(
    vm: *mut JSVM,
    realm: *mut JSRealm,
    id: u64,
) -> *mut JSObject {
    // SAFETY: The caller passes a live VM and realm.
    let (vm, realm) = unsafe { (vm_from_abi(vm), cell_from_abi(realm)) };
    optional_object_into_abi(
        SharedBackingStore::with_id(id).map(|store| ArrayBuffer::create_from_shared_store(vm, realm, store)),
    )
}

/// The first byte of the buffer's data, with the byte length in `out_byte_length`, or null with a length of 0 for a
/// detached buffer and one without bytes. The pointer stays valid until the buffer is detached, resized or given new
/// storage, or its owner moves external storage. Bytes of a SharedArrayBuffer may change at any time. Main thread
/// only.
///
/// # Safety
///
/// `buffer` must be a live ArrayBuffer, and `out_byte_length` valid for writes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn js_array_buffer_data(buffer: *mut JSObject, out_byte_length: *mut usize) -> *mut u8 {
    assert!(!out_byte_length.is_null(), "the embedder passes an out parameter");
    // SAFETY: The caller passes a live buffer.
    let buffer = unsafe { array_buffer_from_abi(buffer) };
    let (data, byte_length) = buffer.with_data_block(|block| match block.byte_buffer {
        DataBlockStorage::Empty => (core::ptr::null_mut(), 0),
        _ if block.size() == 0 => (core::ptr::null_mut(), 0),
        _ => (block.data_at(0), block.size()),
    });
    // SAFETY: The caller passes a valid out parameter.
    unsafe { out_byte_length.write(byte_length) };
    data
}
