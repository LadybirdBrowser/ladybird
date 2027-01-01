/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ops::Range;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
use core::time::Duration;
use std::sync::Arc;

use libgc_api::Trace;
use libgc_api::capi::{GC_PRIMITIVE_STORAGE_NULL_HANDLE, GCPrimitiveStorageHandle, gc_cell_type_info};
use num_bigint::BigInt as NumBigInt;

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell, downcast_ref};
use crate::gc::defer_gc::DeferGc;
use crate::gc::foreign::ForeignCellSlot;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::heap::Heap;
use crate::gc::primitive_storage::{ForeignPrimitiveStorage, OwnedPrimitiveStorage};
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::gc::weak::GcWeak;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::{Object, TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID, ViewWindow};
use crate::layout::value::Value;
use crate::runtime::abstract_operations::ordinary_create_from_constructor_of;
use crate::runtime::array::ArraySearch;
use crate::runtime::big_int::BigInt;
use crate::runtime::byte_length::ByteLength;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::data_view::DataView;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::math_object::round_to_binary16;
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::realm::Realm;
use crate::runtime::shared_backing_store::SharedBackingStore;
use crate::runtime::typed_array::{TypedArrayBase, typed_array_of_object};
use crate::runtime::value::same_value;
use crate::runtime::value_conversions;
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;
use crate::snapshot::expect;
use ak::waiter_list::{self, AgentWaiter, AtomicWaitResult, WaitWord};
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};
use smallvec::SmallVec;

pub use crate::gc::primitive_storage::cage_base as primitive_storage_cage_base;
pub use crate::gc::primitive_storage::{OutOfMemory, ZeroFillNewBytes};

/// GC::PrimitiveStorage::invalid_offset, the offset of a data block without bytes in the cage.
pub const INVALID_DATA_OFFSET: usize = crate::gc::primitive_storage::INVALID_OFFSET;

/// Table 71: The element types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ElementType {
    Uint8,
    Uint8Clamped,
    Uint16,
    Uint32,
    BigUint64,
    Int8,
    Int16,
    Int32,
    BigInt64,
    Float16,
    Float32,
    Float64,
}

impl ElementType {
    /// The Element Size value specified in Table 71 for the Element Type.
    pub const fn size(self) -> usize {
        match self {
            Self::Uint8 | Self::Uint8Clamped | Self::Int8 => 1,
            Self::Uint16 | Self::Int16 | Self::Float16 => 2,
            Self::Uint32 | Self::Int32 | Self::Float32 => 4,
            Self::BigUint64 | Self::BigInt64 | Self::Float64 => 8,
        }
    }

    /// Does converting an element to `target` leave its bytes unchanged?
    pub(super) fn has_same_bit_encoding_as(self, target: Self) -> bool {
        use ElementType::*;
        self == target
            || matches!(
                (self, target),
                (Uint8 | Uint8Clamped, Uint8 | Uint8Clamped | Int8)
                    | (Int8, Uint8)
                    | (Int16 | Uint16, Int16 | Uint16)
                    | (Int32 | Uint32, Int32 | Uint32)
                    | (BigInt64 | BigUint64, BigInt64 | BigUint64)
            )
    }

    fn is_bigint(self) -> bool {
        matches!(self, Self::BigUint64 | Self::BigInt64)
    }
}

/// 25.1.1 Notation (read-modify-write modification function), https://tc39.es/ecma262/#sec-arraybuffer-notation
/// NB: The spec's modification function is an abstract closure. The Atomics functions only ever pass these operations,
///     which the buffer performs itself so that the atomic access to its memory stays here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadWriteModifyOperation {
    Add,
    And,
    Exchange,
    Or,
    Sub,
    Xor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreserveResizability {
    FixedLength,
    PreserveResizability,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    SeqCst,
    Unordered,
}

/// DataBlock::Shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shared {
    No,
    Yes,
}

/// DataBlock::OwnedBackingStore: storage in the primitive storage cage, or none at all for a data block of zero
/// bytes, like an invalid handle.
pub struct OwnedBackingStore {
    storage: Option<OwnedPrimitiveStorage>,
}

impl OwnedBackingStore {
    fn empty() -> Self {
        Self { storage: None }
    }

    fn allocate(size: usize, zero_fill_new_bytes: ZeroFillNewBytes) -> Result<Self, OutOfMemory> {
        if size == 0 {
            return Ok(Self::empty());
        }
        Ok(Self {
            storage: Some(OwnedPrimitiveStorage::allocate(size, zero_fill_new_bytes)?),
        })
    }

    pub fn create_zeroed(size: usize) -> Result<Self, OutOfMemory> {
        Self::allocate(size, ZeroFillNewBytes::Yes)
    }

    pub fn create_uninitialized(size: usize) -> Result<Self, OutOfMemory> {
        Self::allocate(size, ZeroFillNewBytes::No)
    }

    pub fn create_zeroed_with_capacity(size: usize, capacity: usize) -> Result<Self, OutOfMemory> {
        if capacity == 0 {
            return Ok(Self::empty());
        }
        Ok(Self {
            storage: Some(OwnedPrimitiveStorage::reserve(size, capacity, ZeroFillNewBytes::Yes)?),
        })
    }

    /// The handle of the storage, or the null handle while there are no bytes.
    pub fn handle(&self) -> GCPrimitiveStorageHandle {
        self.storage
            .as_ref()
            .map_or(GC_PRIMITIVE_STORAGE_NULL_HANDLE, OwnedPrimitiveStorage::handle)
    }

    #[inline]
    pub fn size(&self) -> usize {
        self.storage.as_ref().map_or(0, OwnedPrimitiveStorage::size)
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.storage.as_ref().map_or(0, OwnedPrimitiveStorage::capacity)
    }

    #[inline]
    pub fn data(&self) -> *mut u8 {
        self.storage
            .as_ref()
            .map_or(core::ptr::null_mut(), OwnedPrimitiveStorage::data)
    }

    #[inline]
    pub fn offset(&self) -> usize {
        self.storage
            .as_ref()
            .map_or(INVALID_DATA_OFFSET, OwnedPrimitiveStorage::offset)
    }

    pub fn set_size(&mut self, new_size: usize, zero_fill_new_bytes: ZeroFillNewBytes) {
        assert!(new_size <= self.capacity());
        self.try_resize(new_size, zero_fill_new_bytes)
            .expect("resizing within the capacity succeeds");
    }

    pub fn try_resize(&mut self, new_size: usize, zero_fill_new_bytes: ZeroFillNewBytes) -> Result<(), OutOfMemory> {
        match &mut self.storage {
            Some(storage) => storage.resize(new_size, zero_fill_new_bytes),
            None => {
                *self = Self::allocate(new_size, zero_fill_new_bytes)?;
                Ok(())
            }
        }
    }

    pub fn try_ensure_capacity(&mut self, new_capacity: usize) -> Result<(), OutOfMemory> {
        if new_capacity <= self.capacity() {
            return Ok(());
        }
        match &mut self.storage {
            Some(storage) => storage.reserve_capacity(new_capacity),
            None => {
                self.storage = Some(OwnedPrimitiveStorage::reserve(0, new_capacity, ZeroFillNewBytes::No)?);
                Ok(())
            }
        }
    }
}

/// DataBlock::ExternalPrimitiveStorage: storage that a cell of the embedder owns, such as a wasm memory or the channel
/// of an AudioBuffer, which the block keeps alive. The byte length is either fixed when the block is made, or the size
/// of the storage, which follows the owner's resizing.
pub struct ExternalPrimitiveStorage {
    owner: ForeignCellSlot,
    storage: ForeignPrimitiveStorage,
    fixed_byte_length: Option<usize>,
}

impl ExternalPrimitiveStorage {
    /// `owner` holds the cell that owns the storage.
    pub fn new(owner: ForeignCellSlot, handle: GCPrimitiveStorageHandle, fixed_byte_length: Option<usize>) -> Self {
        assert!(owner.get().is_some(), "external storage has an owner");
        Self {
            owner,
            storage: ForeignPrimitiveStorage::new(handle),
            fixed_byte_length,
        }
    }

    pub fn owner(&self) -> NonNull<c_void> {
        self.owner.get().expect("external storage has an owner")
    }

    pub fn handle(&self) -> GCPrimitiveStorageHandle {
        self.storage.handle()
    }

    pub fn fixed_byte_length(&self) -> Option<usize> {
        self.fixed_byte_length
    }

    fn byte_length(&self) -> usize {
        self.fixed_byte_length.unwrap_or_else(|| self.storage.size())
    }

    /// The owner if it is an ArrayBuffer of the runtime that owns the storage, as when structured deserialization
    /// makes a growable SharedArrayBuffer that shares the storage of another one. Resizing such storage has to go
    /// through the owner, which keeps the layout of storage it owns at hand.
    fn array_buffer_owning_the_storage(&self) -> Option<Gc<ArrayBuffer>> {
        let owner = self.owner();
        // NB: The owner may be a C++ cell, so its type is looked up through LibGC instead of read from the cell.
        // SAFETY: The block keeps its owner, a cell of the VM's heap, alive.
        let type_info = unsafe { gc_cell_type_info(owner.as_ptr()) };
        if !core::ptr::eq(type_info, &raw const ArrayBuffer::CLASS.type_info) {
            return None;
        }
        // SAFETY: LibGC allocated the owner as an ArrayBuffer.
        let owner = unsafe { Gc::from_non_null(owner.cast::<ArrayBuffer>()) };
        let owns_the_storage = owner.with_data_block(
            |block| matches!(&block.byte_buffer, DataBlockStorage::Owned(buffer) if buffer.handle() == self.handle()),
        );
        owns_the_storage.then_some(owner)
    }
}

/// Copies `count` bytes; the ranges may overlap.
///
/// # Safety
///
/// Both pointers must have `count` accessible bytes.
unsafe fn move_bytes(destination: *mut u8, source: *const u8, count: usize) {
    if count == 0 {
        return;
    }
    assert!(!destination.is_null() && !source.is_null());
    // SAFETY: The caller guarantees that both ranges are accessible.
    unsafe { core::ptr::copy(source, destination, count) };
}

/// The storage of a data block.
pub enum DataBlockStorage {
    Empty,
    Owned(OwnedBackingStore),
    External(ExternalPrimitiveStorage),
    Shared(Arc<SharedBackingStore>),
}

// 6.2.9 Data Blocks, https://tc39.es/ecma262/#sec-data-blocks
pub struct DataBlock {
    pub byte_buffer: DataBlockStorage,
    pub is_shared: Shared,
}

// SAFETY: The owner of external storage is the only cell a data block refers to.
unsafe impl Trace for DataBlock {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let DataBlockStorage::External(storage) = &self.byte_buffer {
            storage.owner.trace(visitor);
        }
    }

    fn edge_stores() -> EdgeStores {
        ForeignCellSlot::edge_stores()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ByteCopy {
    Forward,
    Move,
}

// Dispatch on the element width once, before accessing a range of shared memory.
macro_rules! with_atomic_word {
    ($size:expr, |$word:ident| $body:block) => {
        match $size {
            1 => {
                type $word = AtomicU8;
                $body
            }
            2 => {
                type $word = AtomicU16;
                $body
            }
            4 => {
                type $word = AtomicU32;
                $body
            }
            #[allow(clippy::useless_conversion, reason = "only the widest word is already a u64")]
            8 => {
                type $word = AtomicU64;
                $body
            }
            _ => unreachable!("atomic accesses are 1, 2, 4 or 8 bytes wide"),
        }
    };
}

impl DataBlock {
    pub fn new(buffer: OwnedBackingStore, is_shared: Shared) -> Self {
        Self {
            byte_buffer: DataBlockStorage::Owned(buffer),
            is_shared,
        }
    }

    pub fn external(storage: ExternalPrimitiveStorage, is_shared: Shared) -> Self {
        Self {
            byte_buffer: DataBlockStorage::External(storage),
            is_shared,
        }
    }

    /// A Shared Data Block in the store, which the agents of the process share.
    pub fn shared(store: Arc<SharedBackingStore>) -> Self {
        Self {
            byte_buffer: DataBlockStorage::Shared(store),
            is_shared: Shared::Yes,
        }
    }

    pub fn empty(is_shared: Shared) -> Self {
        Self {
            byte_buffer: DataBlockStorage::Empty,
            is_shared,
        }
    }

    /// Only owned storage can be resized: an embedder resizes the storage it owns, and shared memory keeps its size.
    fn owned_mut(&mut self) -> &mut OwnedBackingStore {
        match &mut self.byte_buffer {
            DataBlockStorage::Empty => unreachable!("the data block is detached"),
            DataBlockStorage::Owned(buffer) => buffer,
            DataBlockStorage::External(_) | DataBlockStorage::Shared(_) => {
                unreachable!("only the runtime's own storage is resized")
            }
        }
    }

    /// The first byte, which is null for an owned block of zero bytes and for external storage that the embedder freed.
    /// Blocks the runtime owns take the inline path; the others are rare enough to take a call.
    #[inline]
    fn data(&self) -> *mut u8 {
        match &self.byte_buffer {
            DataBlockStorage::Owned(buffer) => buffer.data(),
            _ => self.data_of_storage_the_block_does_not_own(),
        }
    }

    #[cold]
    #[inline(never)]
    fn data_of_storage_the_block_does_not_own(&self) -> *mut u8 {
        match &self.byte_buffer {
            DataBlockStorage::Empty => unreachable!("the data block is detached"),
            DataBlockStorage::Owned(buffer) => buffer.data(),
            DataBlockStorage::External(storage) => storage.storage.data(),
            DataBlockStorage::Shared(store) => store.data(),
        }
    }

    #[inline]
    pub fn data_at(&self, byte_offset: usize) -> *mut u8 {
        let data = self.data();
        if data.is_null() {
            assert!(byte_offset == 0);
            return core::ptr::null_mut();
        }
        // NB: This only forms the address, which callers that access the bytes check against the block.
        data.wrapping_add(byte_offset)
    }

    /// The start of a checked range. An empty range is valid even in a detached block.
    #[inline]
    fn bytes_at(&self, offset: usize, length: usize) -> *mut u8 {
        assert!(offset.checked_add(length).is_some_and(|end| end <= self.size()));
        if length == 0 {
            return core::ptr::null_mut();
        }
        let data = self.data_at(offset);
        assert!(!data.is_null());
        data
    }

    /// The caller must keep the block borrowed and exclude conflicting
    /// accesses for the lifetime of any slice made from this pointer.
    /// Typed array elements are naturally aligned and the interpreter
    /// requires a little-endian host, so their native layout matches the bytes.
    #[inline]
    pub(super) fn unshared_bytes(&self, offset: usize, size: usize, count: usize) -> *mut [u8] {
        assert!(self.is_shared == Shared::No);
        let length = count.checked_mul(size).expect("validated view length");
        let data = self.bytes_at(offset, length);
        if length == 0 {
            return &mut [];
        }
        core::ptr::slice_from_raw_parts_mut(data, length)
    }

    /// The aligned bytes at `byte_index` as an atomic, which every access to bytes that are shared goes through.
    #[inline]
    fn atomic_at<A: AtomicWord>(&self, byte_index: usize) -> &A {
        &self.atomic_slice::<A>(byte_index, 1)[0]
    }

    fn atomic_slice<A: AtomicWord>(&self, byte_index: usize, count: usize) -> &[A] {
        let length = count.checked_mul(size_of::<A>()).expect("validated view length");
        let address = self.bytes_at(byte_index, length);
        assert!(address.addr().is_multiple_of(align_of::<A>()));
        // SAFETY: The range is aligned, in bounds and stable while the block is borrowed.
        //         Every bit pattern is valid for an atomic integer. Shared elements use atomic accesses.
        // FIXME: Rust does not support concurrent overlapping atomic accesses of different
        //        widths, which views of the same SharedArrayBuffer can perform.
        unsafe { ak::slice_from_raw_parts(address.cast::<A>(), count) }
    }

    #[inline]
    pub fn copy_to(&self, offset: usize, destination: &mut [u8]) {
        if self.is_shared == Shared::Yes {
            let bytes = self.atomic_slice::<AtomicU8>(offset, destination.len());
            for (byte, source) in destination.iter_mut().zip(bytes) {
                *byte = source.load(Ordering::Relaxed);
            }
            return;
        }
        // SAFETY: The block has the bytes, and the destination is a distinct Rust buffer.
        unsafe {
            move_bytes(
                destination.as_mut_ptr(),
                self.bytes_at(offset, destination.len()),
                destination.len(),
            );
        };
    }

    #[inline]
    fn copy_to_block(
        &self,
        destination: &DataBlock,
        source_offset: usize,
        destination_offset: usize,
        count: usize,
        mode: ByteCopy,
    ) {
        if count == 0 {
            return;
        }

        // NB: copyWithin and set preserve the original bytes. A slice species
        //     can alias the source, in which case each write precedes the next read.
        let overlaps_on_right = destination_offset > source_offset
            && destination_offset - source_offset < count
            && self.shares_storage_with(destination);
        if self.is_shared == Shared::No
            && destination.is_shared == Shared::No
            && (mode == ByteCopy::Move || !overlaps_on_right)
        {
            let source = self.bytes_at(source_offset, count);
            let target = destination.bytes_at(destination_offset, count);
            // SAFETY: Both ranges are in bounds, neither is shared and they may overlap.
            unsafe { move_bytes(target, source, count) };
            return;
        }

        let source = self.atomic_slice::<AtomicU8>(source_offset, count);
        let target = destination.atomic_slice::<AtomicU8>(destination_offset, count);
        let copy = |(from, to): (&AtomicU8, &AtomicU8)| to.store(from.load(Ordering::Relaxed), Ordering::Relaxed);
        let bytes = source.iter().zip(target);
        if mode == ByteCopy::Move && overlaps_on_right {
            bytes.rev().for_each(copy);
        } else {
            bytes.for_each(copy);
        }
    }

    pub fn copy_to_byte_buffer(&self, offset: usize, count: usize) -> Vec<u8> {
        let size = self.size();
        assert!(offset <= size);
        assert!(count <= size - offset);
        let mut destination = vec![0; count];
        self.copy_to(offset, &mut destination);
        destination
    }

    #[inline]
    pub fn overwrite(&self, offset: usize, source: &[u8]) {
        if self.is_shared == Shared::Yes {
            for (byte, &value) in self.atomic_slice::<AtomicU8>(offset, source.len()).iter().zip(source) {
                byte.store(value, Ordering::Relaxed);
            }
            return;
        }
        // SAFETY: The block has the bytes, and the source is a distinct Rust buffer.
        unsafe { move_bytes(self.bytes_at(offset, source.len()), source.as_ptr(), source.len()) };
    }

    pub fn set_size(&mut self, new_size: usize, zero_fill_new_bytes: ZeroFillNewBytes) {
        self.owned_mut().set_size(new_size, zero_fill_new_bytes);
    }

    pub fn try_resize(&mut self, new_size: usize, zero_fill_new_bytes: ZeroFillNewBytes) -> Result<(), OutOfMemory> {
        self.owned_mut().try_resize(new_size, zero_fill_new_bytes)
    }

    pub fn try_ensure_capacity(&mut self, new_capacity: usize) -> Result<(), OutOfMemory> {
        self.owned_mut().try_ensure_capacity(new_capacity)
    }

    #[inline]
    pub fn size(&self) -> usize {
        match &self.byte_buffer {
            DataBlockStorage::Owned(buffer) => buffer.size(),
            DataBlockStorage::Empty => 0,
            _ => self.size_of_storage_the_block_does_not_own(),
        }
    }

    #[cold]
    #[inline(never)]
    fn size_of_storage_the_block_does_not_own(&self) -> usize {
        match &self.byte_buffer {
            DataBlockStorage::Empty => 0,
            DataBlockStorage::Owned(buffer) => buffer.size(),
            DataBlockStorage::External(storage) => storage.byte_length(),
            DataBlockStorage::Shared(store) => store.size(),
        }
    }

    pub fn capacity(&self) -> usize {
        match &self.byte_buffer {
            DataBlockStorage::Empty => 0,
            DataBlockStorage::Owned(buffer) => buffer.capacity(),
            DataBlockStorage::External(storage) => storage.storage.capacity(),
            DataBlockStorage::Shared(store) => store.size(),
        }
    }

    #[inline]
    pub fn offset(&self) -> usize {
        match &self.byte_buffer {
            DataBlockStorage::Empty => INVALID_DATA_OFFSET,
            DataBlockStorage::Owned(buffer) => buffer.offset(),
            DataBlockStorage::External(storage) => storage.storage.offset(),
            DataBlockStorage::Shared(store) => store.offset(),
        }
    }

    /// Whether the bytes are in the cage. Owned and shared storage always are, as the runtime fails to create a block
    /// rather than fall back to memory outside of it, and external storage is while its handle names storage.
    pub fn is_caged(&self) -> bool {
        match &self.byte_buffer {
            DataBlockStorage::Empty => false,
            DataBlockStorage::Owned(_) | DataBlockStorage::Shared(_) => true,
            DataBlockStorage::External(storage) => storage.storage.is_valid(),
        }
    }

    /// The memory that the block makes the heap responsible for. External storage is the owner's.
    pub fn external_memory_size(&self) -> usize {
        match &self.byte_buffer {
            DataBlockStorage::Empty | DataBlockStorage::External(_) => 0,
            DataBlockStorage::Owned(buffer) => buffer.capacity(),
            DataBlockStorage::Shared(store) => store.size(),
        }
    }

    pub fn is_external(&self) -> bool {
        matches!(self.byte_buffer, DataBlockStorage::External(_))
    }

    /// Whether the bytes are in a shared store, which an agent on another thread may write at any time, so that a typed
    /// array must not cache their offset for the interpreter's plain loads and stores.
    pub fn is_in_shared_store(&self) -> bool {
        matches!(self.byte_buffer, DataBlockStorage::Shared(_))
    }

    pub fn shares_storage_with(&self, other: &DataBlock) -> bool {
        if matches!(self.byte_buffer, DataBlockStorage::Empty) || matches!(other.byte_buffer, DataBlockStorage::Empty) {
            return false;
        }
        // NB: Two blocks of zero bytes share the storage they do not have.
        core::ptr::eq(self.data(), other.data())
    }

    /// The bits of a typed array element, as read by GetValueFromBuffer
    /// with unordered access and little-endian byte order.
    pub(super) fn load_typed_element(&self, byte_index: usize, size: usize) -> u64 {
        if self.is_shared == Shared::Yes {
            self.atomic_load(byte_index, size, Ordering::Relaxed)
        } else {
            self.load(byte_index, size)
        }
    }

    /// Loads the element of `size` bytes at `byte_index`, which needs no alignment, as a little-endian integer.
    fn load(&self, byte_index: usize, size: usize) -> u64 {
        // SAFETY: The block has the element's bytes.
        // FIXME: Another agent may access them at the same time if a DataView of a shared block gets here.
        unsafe { read_element_bits(self.bytes_at(byte_index, size), size) }
    }

    /// Stores the low `size` bytes of `value`, little-endian, at `byte_index`, which needs no alignment.
    fn store(&self, byte_index: usize, size: usize, value: u64) {
        // SAFETY: The block has the element's bytes.
        // FIXME: Another agent may access them at the same time if a DataView of a shared block gets here.
        unsafe { write_element_bits(self.bytes_at(byte_index, size), size, value) };
    }

    fn atomic_load(&self, byte_index: usize, size: usize, ordering: Ordering) -> u64 {
        with_atomic_word!(size, |Word| {
            u64::from(self.atomic_at::<Word>(byte_index).load(ordering))
        })
    }

    /// Stores `value`, truncated to the access size.
    fn atomic_store(&self, byte_index: usize, size: usize, value: u64, ordering: Ordering) {
        with_atomic_word!(size, |Word| {
            self.atomic_at::<Word>(byte_index).store(value as _, ordering);
        });
    }

    fn atomic_read_modify_write(
        &self,
        byte_index: usize,
        size: usize,
        operation: ReadWriteModifyOperation,
        operand: u64,
    ) -> u64 {
        with_atomic_word!(size, |Word| {
            let atomic = self.atomic_at::<Word>(byte_index);
            let ordering = Ordering::SeqCst;
            let operand = operand as _;
            u64::from(match operation {
                ReadWriteModifyOperation::Add => atomic.fetch_add(operand, ordering),
                ReadWriteModifyOperation::And => atomic.fetch_and(operand, ordering),
                ReadWriteModifyOperation::Exchange => atomic.swap(operand, ordering),
                ReadWriteModifyOperation::Or => atomic.fetch_or(operand, ordering),
                ReadWriteModifyOperation::Sub => atomic.fetch_sub(operand, ordering),
                ReadWriteModifyOperation::Xor => atomic.fetch_xor(operand, ordering),
            })
        })
    }

    fn atomic_compare_exchange(&self, byte_index: usize, size: usize, expected: u64, replacement: u64) -> u64 {
        with_atomic_word!(size, |Word| {
            let atomic = self.atomic_at::<Word>(byte_index);
            let observed = atomic.compare_exchange(expected as _, replacement as _, Ordering::SeqCst, Ordering::SeqCst);
            u64::from(observed.unwrap_or_else(|observed| observed))
        })
    }
}

/// The atomic integer types, the only types DataBlock::atomic_at() hands out, as every bit pattern is one of their
/// values.
trait AtomicWord {}
impl AtomicWord for AtomicU8 {}
impl AtomicWord for AtomicU16 {}
impl AtomicWord for AtomicU32 {}
impl AtomicWord for AtomicU64 {}

/// A large allocation that fails may succeed once dead buffers pinning address space are collected, so it is retried
/// once after a collection before giving up, as WebKit does.
fn allocate_or_retry_after_gc<T>(heap: &Heap, allocate: impl Fn() -> Result<T, OutOfMemory>) -> Result<T, OutOfMemory> {
    let result = allocate();
    if result.is_err() {
        heap.collect_garbage();
        return allocate();
    }
    result
}

/// The views that cache the data offset of a buffer. Most buffers have one view, which needs no storage of its own.
type CachedViews = SmallVec<[GcWeak<Object>; 1]>;
const _: () = assert!(size_of::<CachedViews>() == size_of::<Vec<GcWeak<Object>>>());

fn no_memory_for_buffer() -> Refusal {
    Refusal::new("there is not enough memory for a buffer")
}

/// The bytes, unless the buffer is detached.
impl SnapshotField for DataBlock {
    fn wire() -> Wire {
        Wire::Record(vec![
            Field::new("is shared", Wire::Boolean),
            Field::new("bytes", Wire::optional(Wire::Bytes)),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        match &self.byte_buffer {
            DataBlockStorage::External(_) => return writer.refuse("a buffer with the memory of something else"),
            DataBlockStorage::Shared(store) if Arc::strong_count(store) != 1 => {
                return writer.refuse("a SharedArrayBuffer that others share");
            }
            DataBlockStorage::Empty | DataBlockStorage::Owned(_) | DataBlockStorage::Shared(_) => {}
        }
        writer.write_boolean(self.is_shared == Shared::Yes);
        let is_detached = matches!(self.byte_buffer, DataBlockStorage::Empty);
        writer.write_boolean(!is_detached);
        if !is_detached {
            // SAFETY: Nothing writes to the block or resizes it while a page is saved.
            writer.write_bytes(unsafe { ak::slice_from_raw_parts(self.data(), self.size()) });
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let is_shared = match loader.read_boolean()? {
            true => Shared::Yes,
            false => Shared::No,
        };
        if !loader.read_boolean()? {
            return Ok(Self::empty(is_shared));
        }
        let bytes = loader.read_bytes()?;
        let block = match is_shared == Shared::Yes && !bytes.is_empty() {
            true => SharedBackingStore::create(bytes.len()).map(Self::shared),
            false => OwnedBackingStore::create_uninitialized(bytes.len()).map(|store| Self::new(store, is_shared)),
        };
        let block = block.map_err(|_| no_memory_for_buffer())?;
        block.overwrite(0, bytes);
        Ok(block)
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "ArrayBuffer", after = ArrayBuffer::finish_loading)]
pub struct ArrayBuffer {
    base: Object,
    #[snapshot("[[ArrayBufferData]]")]
    data_block: GcRefCell<DataBlock>,
    #[snapshot("[[ArrayBufferMaxByteLength]]")]
    max_byte_length: Cell<Option<usize>>,
    /// The offset in the cage of the bytes of a fixed-length Shared Data Block in a shared store, which never move, and
    /// `TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID` for every other buffer. The views of such a block cache no data offset,
    /// so that the plain loads and stores of the interpreter and of compiled code take the slow path, but the atomic
    /// accesses of compiled code reach the bytes through this (see `update_shared_store_data_offset()`).
    #[snapshot(made_again = "a cache", init = Cell::new(TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID))]
    pub(crate) shared_store_data_offset: Cell<usize>,
    // The various detach related members of ArrayBuffer are not used by any ECMA262 functionality,
    // but are required to be available for the use of various harnesses like the Test262 test runner.
    #[snapshot("[[ArrayBufferDetachKey]]")]
    detach_key: RecordedCell<Value>,
    /// The views that cache the offset of this buffer's data in the cage, which has to be invalidated once the data
    /// moves or goes away.
    #[gc(untraced)]
    #[snapshot(made_again = "views register with their buffer")]
    cached_views: RefCell<CachedViews>,
}

impl ViewWindow {
    /// Takes the window for damaged if it shows more than `buffer` can have.
    pub(crate) fn check_loaded(
        &self,
        buffer: &ArrayBuffer,
        byte_length: ByteLength,
        element_size: usize,
    ) -> Result<(), Refusal> {
        if buffer.is_detached() {
            return Ok(());
        }
        let limit = match buffer.is_fixed_length() {
            true => buffer.byte_length(),
            false => buffer.max_byte_length(),
        };
        let offset = self.byte_offset.get();
        let is_within_buffer = match (self.length(), byte_length) {
            (ByteLength::Auto, ByteLength::Auto) => !buffer.is_fixed_length() && offset <= limit,
            (ByteLength::Length(count), ByteLength::Length(length)) => {
                count.checked_mul(element_size) == Some(length)
                    && offset.checked_add(length).is_some_and(|end| end <= limit)
            }
            _ => false,
        };
        expect(
            is_within_buffer && offset.is_multiple_of(element_size),
            "a view is out of the bounds of its buffer",
        )
    }

    pub fn new(length: ByteLength, byte_offset: usize) -> Self {
        let (length_alternative, length) = length.into_parts();
        Self {
            length: Cell::new(length),
            indexable_length: Cell::new(0),
            length_alternative: Cell::new(length_alternative),
            byte_offset: Cell::new(byte_offset),
            cached_data_offset: Cell::new(TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID),
        }
    }

    pub fn length(&self) -> ByteLength {
        ByteLength::from_parts(self.length_alternative.get(), self.length.get())
    }

    pub fn set_length(&self, length: ByteLength) {
        let (length_alternative, length) = length.into_parts();
        self.length.set(length);
        self.length_alternative.set(length_alternative);
        self.update_indexable_length();
    }

    /// NB: Everything that changes the length or the cached offset ends with this.
    fn update_indexable_length(&self) {
        const LENGTH_CAP: usize = 1 << 31;
        self.indexable_length.set(match self.cached_data_offset.get() {
            TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID => 0,
            _ => self.length.get().min(LENGTH_CAP) as u32,
        });
    }

    /// The window of `view` if it is a typed array or a DataView, with the buffer it views.
    fn of_view(view: &Object) -> Option<(&ViewWindow, Gc<ArrayBuffer>)> {
        if view.is_typed_array() {
            let typed_array = typed_array_of_object(view);
            return Some((&typed_array.window, typed_array.viewed_array_buffer()));
        }
        let data_view = downcast_ref::<Object, DataView>(view)?;
        Some((data_view.window(), data_view.viewed_array_buffer()))
    }

    /// Caches the offset of the data of `buffer`, the buffer of the view `view` whose window this is, where the buffer
    /// can say where that is, and registers the view with the buffer so that the buffer invalidates it once the data
    /// moves or goes away. Invalidates the cached offset otherwise. The code that makes a view calls this once all its
    /// slots are set, and so does code that changes them.
    pub fn update_cached_data_offset(&self, vm: &Vm, view: Gc<Object>, buffer: Option<Gc<ArrayBuffer>>) {
        // NB: Compiled code takes the length it reads where the offset is cached as the length of the view, which it
        //     is for views of fixed-length buffers, whose length is never auto.
        let Some((buffer, cached_data_offset)) = buffer
            .filter(|_| !self.length().is_auto())
            .and_then(|buffer| Some((buffer, buffer.cacheable_view_data_offset(self.byte_offset.get())?)))
        else {
            self.invalidate_cached_data_offset(vm, view);
            return;
        };
        // NB: A view with a cached offset is registered with its buffer, so only one without needs registering.
        if self.cached_data_offset.get() == TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID {
            buffer.register_cached_view(GcWeak::new(vm.heap(), view));
        }
        self.set_cached_data_offset(vm, view, cached_data_offset);
    }

    /// Forgets the cached offset of the data of the view `view` whose window this is.
    pub fn invalidate_cached_data_offset(&self, vm: &Vm, view: Gc<Object>) {
        self.set_cached_data_offset(vm, view, TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID);
    }

    /// NB: Nothing else changes the cached offset of a view, on which compiled code may depend.
    fn set_cached_data_offset(&self, vm: &Vm, view: Gc<Object>, offset: usize) {
        let old_offset = self.cached_data_offset.replace(offset);
        self.update_indexable_length();
        if old_offset != offset && old_offset != TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID {
            crate::jit::dependencies::note_moved_view_storage(vm, view, old_offset);
        }
    }
}

define_cell!(
    ArrayBuffer,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl Finalize for ArrayBuffer {
    fn finalize(&self) {
        let is_shared = self.data_block.borrow().is_shared;
        drop(self.data_block.replace(DataBlock::empty(is_shared)));
        self.update_shared_store_data_offset();
    }
}

impl ExternalMemorySize for ArrayBuffer {
    fn external_memory_size(&self) -> usize {
        self.data_block.borrow().external_memory_size()
    }
}

fn prototype_for_shared_state(vm: &Vm, realm: Gc<Realm>, is_shared: Shared) -> Gc<Object> {
    match is_shared {
        Shared::No => realm.intrinsics().array_buffer_prototype(vm),
        Shared::Yes => realm.intrinsics().shared_array_buffer_prototype(vm),
    }
}

impl ArrayBuffer {
    /// Makes the room that the buffer can grow in.
    fn finish_loading(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        if let Some(capacity) = self.max_byte_length.get()
            && !self.is_detached()
        {
            let (bytes, is_shared) =
                self.with_data_block(|block| (block.copy_to_byte_buffer(0, block.size()), block.is_shared));
            expect(
                bytes.len() <= capacity && !exceeds_max_array_buffer_byte_length(capacity, None),
                "a buffer has an impossible [[ArrayBufferMaxByteLength]]",
            )?;
            let store = OwnedBackingStore::create_zeroed_with_capacity(bytes.len(), capacity);
            let block = DataBlock::new(store.map_err(|_| no_memory_for_buffer())?, is_shared);
            block.overwrite(0, &bytes);
            drop(self.data_block.replace(block));
        }
        self.update_shared_store_data_offset();
        Ok(())
    }

    fn new_with_buffer(
        vm: &Vm,
        realm: Gc<Realm>,
        buffer: OwnedBackingStore,
        is_shared: Shared,
        prototype: Gc<Object>,
    ) -> Self {
        Self {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            data_block: GcRefCell::new(DataBlock::new(buffer, is_shared)),
            max_byte_length: Cell::new(None),
            shared_store_data_offset: Cell::new(TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID),
            detach_key: RecordedCell::new(Value::UNDEFINED),
            cached_views: RefCell::new(CachedViews::new()),
        }
    }

    pub fn new(vm: &Vm, realm: Gc<Realm>, is_shared: Shared, prototype: Gc<Object>) -> Self {
        Self {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            data_block: GcRefCell::new(DataBlock::empty(is_shared)),
            max_byte_length: Cell::new(None),
            shared_store_data_offset: Cell::new(TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID),
            detach_key: RecordedCell::new(Value::UNDEFINED),
            cached_views: RefCell::new(CachedViews::new()),
        }
    }

    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        byte_length: usize,
        is_shared: Shared,
    ) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
        if exceeds_max_array_buffer_byte_length(byte_length, None) {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array buffer"]);
        }
        let Ok(buffer) = allocate_or_retry_after_gc(vm.heap(), || OwnedBackingStore::create_zeroed(byte_length)) else {
            return vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::NotEnoughMemoryToAllocate,
                &[&byte_length],
            );
        };

        let prototype = prototype_for_shared_state(vm, realm, is_shared);
        let array_buffer = realm.create_object(vm, |_| {
            ArrayBuffer::new_with_buffer(vm, realm, buffer, is_shared, prototype)
        });
        vm.heap()
            .did_allocate_external_memory(array_buffer.external_memory_size());
        Ok(array_buffer)
    }

    /// ArrayBuffer::create(Realm&, ByteBuffer, DataBlock::Shared)
    pub fn create_from_bytes(vm: &Vm, realm: Gc<Realm>, bytes: &[u8], is_shared: Shared) -> Gc<ArrayBuffer> {
        let owned_buffer =
            OwnedBackingStore::create_uninitialized(bytes.len()).expect("allocating the data block succeeds");
        let prototype = prototype_for_shared_state(vm, realm, is_shared);
        let array_buffer = realm.create_object(vm, |_| {
            ArrayBuffer::new_with_buffer(vm, realm, owned_buffer, is_shared, prototype)
        });
        array_buffer.overwrite(0, bytes);
        vm.heap()
            .did_allocate_external_memory(array_buffer.external_memory_size());
        array_buffer
    }

    /// A buffer of `byte_length` bytes that `write` fills in place, as an encoder fills the buffer it returns, so that
    /// the bytes are not zeroed only to be overwritten. `write` returns the number of bytes it initialized, which has
    /// to be every byte it is given, as nothing else initializes them before the buffer is returned. Throws a
    /// RangeError when the bytes cannot be allocated, where create_from_bytes() aborts.
    pub fn try_create_written_by(
        vm: &Vm,
        realm: Gc<Realm>,
        byte_length: usize,
        is_shared: Shared,
        write: impl FnOnce(&mut [MaybeUninit<u8>]) -> usize,
    ) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
        Self::try_create_written_prefix(vm, realm, byte_length, is_shared, |output| {
            let written = write(output);
            assert_eq!(
                written, byte_length,
                "the writer initializes every byte of the new buffer"
            );
            Ok(written)
        })
    }

    /// Like try_create_written_by, but a decoder may know only an upper bound on the size.
    /// Only publish the initialized prefix, and discard the whole allocation on an error.
    pub(crate) fn try_create_written_prefix(
        vm: &Vm,
        realm: Gc<Realm>,
        byte_length: usize,
        is_shared: Shared,
        write: impl FnOnce(&mut [MaybeUninit<u8>]) -> ThrowCompletionOr<usize>,
    ) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
        if exceeds_max_array_buffer_byte_length(byte_length, None) {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"array buffer"]);
        }
        let Ok(mut buffer) =
            allocate_or_retry_after_gc(vm.heap(), || OwnedBackingStore::create_uninitialized(byte_length))
        else {
            return vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::NotEnoughMemoryToAllocate,
                &[&byte_length],
            );
        };
        // SAFETY: Only this writer can access the new backing store until we publish the buffer.
        let output = unsafe { ak::slice_from_raw_parts_mut(buffer.data().cast(), byte_length) };
        let written = write(output)?;
        assert!(written <= byte_length);
        // NB: set_size keeps the entire allocation. If whitespace left more unused bytes than
        //     decoded ones, try to keep just the initialized prefix. The smallest nonempty
        //     primitive storage slot already holds 16 bytes.
        if written < byte_length - written
            && (written == 0 || byte_length > 16)
            && let Ok(compact) = OwnedBackingStore::create_uninitialized(written)
        {
            // SAFETY: The writer initialized this prefix and the new store has room for it.
            unsafe { move_bytes(compact.data(), buffer.data(), written) };
            buffer = compact;
        } else if written < byte_length {
            buffer.set_size(written, ZeroFillNewBytes::No);
        }
        let prototype = prototype_for_shared_state(vm, realm, is_shared);
        let array_buffer = realm.create_object(vm, |_| {
            ArrayBuffer::new_with_buffer(vm, realm, buffer, is_shared, prototype)
        });
        vm.heap()
            .did_allocate_external_memory(array_buffer.external_memory_size());
        Ok(array_buffer)
    }

    /// ArrayBuffer::create(Realm&, DataBlock)
    pub fn create_from_data_block(vm: &Vm, realm: Gc<Realm>, block: DataBlock) -> Gc<ArrayBuffer> {
        let is_shared = block.is_shared;
        let prototype = prototype_for_shared_state(vm, realm, is_shared);
        let array_buffer = realm.create_object(vm, |_| ArrayBuffer::new(vm, realm, is_shared, prototype));
        array_buffer.set_data_block(vm, block);
        array_buffer
    }

    /// A fixed-length SharedArrayBuffer over a store that another agent of this process made, as structured
    /// deserialization creates it.
    pub fn create_from_shared_store(vm: &Vm, realm: Gc<Realm>, store: Arc<SharedBackingStore>) -> Gc<ArrayBuffer> {
        Self::create_from_data_block(vm, realm, DataBlock::shared(store))
    }

    pub fn byte_length(&self) -> usize {
        self.data_block.borrow().size()
    }

    /// The storage of the data block, for code that has to look into its kind, like StructuredSerialize, which shares
    /// it with other blocks.
    pub fn with_data_block<R>(&self, callback: impl FnOnce(&DataBlock) -> R) -> R {
        callback(&self.data_block.borrow())
    }

    pub fn copy_to(&self, offset: usize, destination: &mut [u8]) {
        self.data_block.borrow().copy_to(offset, destination);
    }

    pub fn copy_to_byte_buffer(&self, offset: usize, count: usize) -> Vec<u8> {
        self.data_block.borrow().copy_to_byte_buffer(offset, count)
    }

    pub fn copy_all_to_byte_buffer(&self) -> Vec<u8> {
        let data_block = self.data_block.borrow();
        data_block.copy_to_byte_buffer(0, data_block.size())
    }

    #[inline(always)]
    pub fn copy_data_to(
        &self,
        destination: &ArrayBuffer,
        source_offset: usize,
        destination_offset: usize,
        count: usize,
    ) {
        let source_block = self.data_block.borrow();
        let destination_block = destination.data_block.borrow();
        source_block.copy_to_block(
            &destination_block,
            source_offset,
            destination_offset,
            count,
            ByteCopy::Forward,
        );
    }

    /// Copy typed array elements in ascending order. Equal types use byte
    /// accesses. Conversions on shared buffers use atomic element accesses.
    pub(super) fn copy_elements_to(
        &self,
        destination: &ArrayBuffer,
        source_offset: usize,
        source_type: ElementType,
        destination_offset: usize,
        destination_type: ElementType,
        count: usize,
    ) {
        assert!(source_type.is_bigint() == destination_type.is_bigint());
        if count == 0 {
            return;
        }

        let source_block = self.data_block.borrow();
        let destination_block = destination.data_block.borrow();
        let shared = source_block.is_shared == Shared::Yes || destination_block.is_shared == Shared::Yes;
        if source_type == destination_type || (!shared && source_type.has_same_bit_encoding_as(destination_type)) {
            let bytes = count.checked_mul(source_type.size()).expect("validated view length");
            source_block.copy_to_block(
                &destination_block,
                source_offset,
                destination_offset,
                bytes,
                ByteCopy::Forward,
            );
            return;
        }

        let (source_size, destination_size) = (source_type.size(), destination_type.size());
        // NB: A species constructor can return an overlapping view. In that case
        //     read each element immediately before writing its converted value.
        if shared || source_block.shares_storage_with(&destination_block) {
            for index in 0..count {
                let bits =
                    source_block.atomic_load(source_offset + index * source_size, source_size, Ordering::Relaxed);
                let converted = if source_type.is_bigint() {
                    bits
                } else {
                    number_to_element_bits(destination_type, number_from_element_bits(source_type, bits))
                };
                destination_block.atomic_store(
                    destination_offset + index * destination_size,
                    destination_size,
                    converted,
                    Ordering::Relaxed,
                );
            }
            return;
        }

        // SAFETY: The checked ranges are in distinct, unshared backing stores.
        //         No conversion runs script or accesses either range indirectly.
        let (source, target) = unsafe {
            (
                &*source_block.unshared_bytes(source_offset, source_size, count),
                &mut *destination_block.unshared_bytes(destination_offset, destination_size, count),
            )
        };

        // OPTIMIZATION: Dispatch on both element types outside the copy loop.
        use ElementType::*;
        macro_rules! convert {
            ($word:ty, $kind:ident) => {{
                let values = bytemuck::cast_slice::<u8, $word>(source);
                let number = |bits| number_from_element_bits($kind, bits as u64);
                let integer = |bits| match $kind {
                    Float16 | Float32 | Float64 => value_conversions::to_i32(number(bits)),
                    _ => bits as i32,
                };
                write_numbers(target, destination_type, values, number, integer);
            }};
        }
        match source_type {
            Uint8 | Uint8Clamped => convert!(u8, Uint8),
            Int8 => convert!(i8, Int8),
            Int16 => convert!(i16, Int16),
            Uint16 => convert!(u16, Uint16),
            Int32 => convert!(i32, Int32),
            Uint32 => convert!(u32, Uint32),
            Float16 => convert!(u16, Float16),
            Float32 => convert!(u32, Float32),
            Float64 => convert!(u64, Float64),
            BigInt64 | BigUint64 => unreachable!("BigInt arrays have the same bit encoding"),
        }
    }

    pub fn copy_data_to_block(
        &self,
        destination: &DataBlock,
        source_offset: usize,
        destination_offset: usize,
        count: usize,
    ) {
        self.data_block.borrow().copy_to_block(
            destination,
            source_offset,
            destination_offset,
            count,
            ByteCopy::Forward,
        );
    }

    pub fn overwrite(&self, offset: usize, source: &[u8]) {
        self.data_block.borrow().overwrite(offset, source);
    }

    pub fn move_data(&self, destination_offset: usize, source_offset: usize, count: usize) {
        let block = self.data_block.borrow();
        block.copy_to_block(&block, source_offset, destination_offset, count, ByteCopy::Move);
    }

    pub(super) fn sort_elements(&self, offset: usize, element_type: ElementType, count: usize) {
        use ElementType::*;
        if count < 2 {
            return;
        }

        // NB: CompareTypedArrayElements orders -0 before +0 and all NaNs last.
        //     Treat the bits as signed integers, reversing the magnitude of
        //     negative numbers and clearing the sign of negative NaNs.
        fn sort_floats<T: num_traits::PrimInt + num_traits::Signed>(values: &mut [T], infinity: T) {
            let magnitude_mask = T::max_value();
            for bits in &mut *values {
                if *bits < T::zero() {
                    let magnitude = *bits & magnitude_mask;
                    *bits = if magnitude > infinity {
                        magnitude
                    } else {
                        *bits ^ magnitude_mask
                    };
                }
            }
            values.sort_unstable();
            for bits in values {
                if *bits < T::zero() {
                    *bits = *bits ^ magnitude_mask;
                }
            }
        }

        let block = self.data_block.borrow();
        let size = element_type.size();
        // SAFETY: The range is checked and only this thread accesses it.
        //         Sorting primitive values cannot re-enter the VM.
        let bytes = unsafe { &mut *block.unshared_bytes(offset, size, count) };
        match element_type {
            // OPTIMIZATION: Once there are at least as many bytes as possible
            //               values, count each value instead of comparing pairs.
            Int8 | Uint8 | Uint8Clamped if bytes.len() > usize::from(u8::MAX) => {
                let mut counts = [0usize; 256];
                for &byte in bytes.iter() {
                    counts[usize::from(byte)] += 1;
                }
                let first = if element_type == Int8 { i8::MIN as u8 } else { 0 };
                let mut start = 0;
                for rank in 0..=u8::MAX {
                    let byte = first.wrapping_add(rank);
                    let end = start + counts[usize::from(byte)];
                    bytes[start..end].fill(byte);
                    start = end;
                }
            }
            Uint8 | Uint8Clamped => bytes.sort_unstable(),
            Int8 => bytemuck::cast_slice_mut::<_, i8>(bytes).sort_unstable(),
            Int16 => bytemuck::cast_slice_mut::<_, i16>(bytes).sort_unstable(),
            Uint16 => bytemuck::cast_slice_mut::<_, u16>(bytes).sort_unstable(),
            Int32 => bytemuck::cast_slice_mut::<_, i32>(bytes).sort_unstable(),
            Uint32 => bytemuck::cast_slice_mut::<_, u32>(bytes).sort_unstable(),
            BigInt64 => bytemuck::cast_slice_mut::<_, i64>(bytes).sort_unstable(),
            BigUint64 => bytemuck::cast_slice_mut::<_, u64>(bytes).sort_unstable(),
            Float16 => sort_floats(
                bytemuck::cast_slice_mut(bytes),
                f64_to_binary16_bits(f64::INFINITY) as i16,
            ),
            Float32 => sort_floats(bytemuck::cast_slice_mut(bytes), f32::INFINITY.to_bits() as i32),
            Float64 => sort_floats(bytemuck::cast_slice_mut(bytes), f64::INFINITY.to_bits() as i64),
        }
    }

    pub(super) fn reverse_elements(&self, offset: usize, size: usize, count: usize) {
        if count < 2 {
            return;
        }
        let block = self.data_block.borrow();
        if block.is_shared == Shared::Yes {
            with_atomic_word!(size, |Word| {
                let elements = block.atomic_slice::<Word>(offset, count);
                for (left, right) in elements.iter().zip(elements.iter().rev()).take(count / 2) {
                    let lower = left.load(Ordering::Relaxed);
                    let upper = right.load(Ordering::Relaxed);
                    left.store(upper, Ordering::Relaxed);
                    right.store(lower, Ordering::Relaxed);
                }
            });
            return;
        }

        // SAFETY: The range is checked and only this thread accesses the bytes.
        //         Reversing the slice cannot re-enter the VM or move the storage.
        let bytes = unsafe { &mut *block.unshared_bytes(offset, size, count) };
        match size {
            1 => bytes.reverse(),
            2 => bytemuck::cast_slice_mut::<_, u16>(bytes).reverse(),
            4 => bytemuck::cast_slice_mut::<_, u32>(bytes).reverse(),
            8 => bytemuck::cast_slice_mut::<_, u64>(bytes).reverse(),
            _ => unreachable!("elements have 1, 2, 4 or 8 bytes"),
        }
    }

    /// Search a validated range without converting each element to a JS value.
    pub(super) fn find_element(
        &self,
        search: ArraySearch,
        offset: usize,
        element_type: ElementType,
        count: usize,
        needle: Value,
    ) -> Option<usize> {
        use ElementType::*;
        use wide::{u8x64, u16x32, u32x16, u64x8};

        // NB: Neither equality operation coerces the needle. Rounding, truncating or
        //     wrapping a value to fit would produce a false match.
        let size = element_type.size();
        let mut mask = u64::MAX;
        let bits = match element_type {
            BigInt64 if needle.is_bigint() => i64::try_from(needle.as_bigint().big_integer()).ok()? as u64,
            BigUint64 if needle.is_bigint() => needle.as_bigint().to_u64_if_exact()?,
            BigInt64 | BigUint64 => return None,
            _ if !needle.is_number() => return None,
            Float16 | Float32 | Float64 if needle.is_nan() || needle.as_f64() == 0.0 => {
                // NB: Both signs of zero compare equal. NaNs have a magnitude greater
                //     than infinity, and only SameValueZero can match them.
                mask = (1 << (size * 8 - 1)) - 1;
                if needle.is_nan() {
                    if search != ArraySearch::Includes {
                        return None;
                    }
                    number_to_element_bits(element_type, f64::INFINITY)
                } else {
                    0
                }
            }
            _ => {
                let number = needle.as_f64();
                let bits = number_to_element_bits(element_type, number);
                if number_from_element_bits(element_type, bits) != number {
                    return None;
                }
                bits
            }
        };

        let matches = |element: u64| {
            if needle.is_nan() {
                element & mask > bits
            } else {
                element & mask == bits
            }
        };
        let block = self.data_block.borrow();
        if block.is_shared == Shared::Yes {
            return with_atomic_word!(size, |Word| {
                let elements = block.atomic_slice::<Word>(offset, count);
                search.position(elements, |element| matches(u64::from(element.load(Ordering::Relaxed))))
            });
        }

        // SAFETY: The block has these bytes, is not shared and cannot change during the search.
        let bytes = unsafe { &*block.unshared_bytes(offset, size, count) };
        macro_rules! find {
            ($word:ty, $vector:ty) => {{
                let elements = bytemuck::cast_slice::<u8, $word>(bytes);
                let scalar = |&element: &$word| matches(u64::from(element));
                let mask = <$vector>::splat(mask as $word);
                let target = <$vector>::splat(bits as $word);
                let words = |chunk: &[$word; <$vector>::LANES as usize]| <$vector>::from_array(*chunk) & mask;
                if needle.is_nan() {
                    search.find_in_chunks(elements, scalar, |chunk| {
                        words(chunk).simd_gt(target).to_bitmask()
                    })
                } else {
                    search.find_in_chunks(elements, scalar, |chunk| {
                        words(chunk).simd_eq(target).to_bitmask()
                    })
                }
            }};
        }
        match size {
            1 => find!(u8, u8x64),
            2 => find!(u16, u16x32),
            4 => find!(u32, u32x16),
            8 => find!(u64, u64x8),
            _ => unreachable!("elements have 1, 2, 4 or 8 bytes"),
        }
    }

    /// GetValueFromBuffer for consecutive elements of a view. Borrow and
    /// check the buffer once. The caller defers collection while we create BigInts.
    pub(super) fn read_elements(
        &self,
        vm: &Vm,
        _defer_gc: &DeferGc<'_>,
        offset: usize,
        element_type: ElementType,
        values: &mut [Value],
    ) {
        use ElementType::*;
        if values.is_empty() {
            return;
        }
        let block = self.data_block.borrow();
        if block.is_shared == Shared::Yes {
            with_atomic_word!(element_type.size(), |Word| {
                let elements = block.atomic_slice::<Word>(offset, values.len());
                for (element, value) in elements.iter().zip(values) {
                    *value = raw_bytes_to_numeric(vm, element_type, u64::from(element.load(Ordering::Relaxed)), true);
                }
            });
            return;
        }
        // SAFETY: The block stays borrowed, GC is deferred, and the conversion cannot run script.
        let bytes = unsafe { &*block.unshared_bytes(offset, element_type.size(), values.len()) };
        macro_rules! read {
            ($word:ty, $kind:ident) => {
                for (&bits, value) in bytemuck::cast_slice::<u8, $word>(bytes).iter().zip(values) {
                    *value = raw_bytes_to_numeric(vm, $kind, u64::from(bits), true);
                }
            };
        }
        match element_type {
            Uint8 | Uint8Clamped => read!(u8, Uint8),
            Int8 => read!(u8, Int8),
            Int16 => read!(u16, Int16),
            Uint16 => read!(u16, Uint16),
            Int32 => read!(u32, Int32),
            Uint32 => read!(u32, Uint32),
            Float16 => read!(u16, Float16),
            Float32 => read!(u32, Float32),
            Float64 => read!(u64, Float64),
            BigInt64 => read!(u64, BigInt64),
            BigUint64 => read!(u64, BigUint64),
        }
    }

    /// Write the low `size` bytes of `bits` to each element, as repeated
    /// SetValueInBuffer with unordered, little-endian stores would.
    pub(super) fn fill_elements(&self, offset: usize, size: usize, bits: u64, count: usize) {
        if count == 0 {
            return;
        }
        let block = self.data_block.borrow();
        if block.is_shared == Shared::Yes {
            with_atomic_word!(size, |Word| {
                for element in block.atomic_slice::<Word>(offset, count) {
                    element.store(bits as _, Ordering::Relaxed);
                }
            });
            return;
        }
        // SAFETY: Filling the checked range cannot access the backing store indirectly.
        let bytes = unsafe { &mut *block.unshared_bytes(offset, size, count) };
        match size {
            1 => bytes.fill(bits as u8),
            2 => bytemuck::cast_slice_mut(bytes).fill(bits as u16),
            4 => bytemuck::cast_slice_mut(bytes).fill(bits as u32),
            8 => bytemuck::cast_slice_mut(bytes).fill(bits),
            _ => unreachable!("elements have 1, 2, 4 or 8 bytes"),
        }
    }

    /// Convert a list of primitive values directly into the destination.
    /// No stores take place if any conversion needs the ordinary path.
    pub(super) fn try_write_elements(
        &self,
        vm: &Vm,
        offset: usize,
        element_type: ElementType,
        values: &[Value],
    ) -> bool {
        if values.is_empty() {
            return true;
        }
        let size = element_type.size();
        let block = self.data_block.borrow();
        if block.is_shared == Shared::Yes {
            return false;
        }

        // OPTIMIZATION: Check the entire slice so the compiler can test
        //               several tags per instruction.
        if element_type.is_bigint() {
            if !values.iter().all(|value| value.is_bigint()) {
                return false;
            }
        } else if !values.iter().fold(true, |valid, value| valid & value.is_number()) {
            // NB: Other primitive values can be converted without running
            //     script, except for BigInts and Symbols which would throw.
            if !values
                .iter()
                .all(|value| value.is_number() || value.is_boolean() || value.is_nullish() || value.is_string())
            {
                return false;
            }
            for (index, value) in values.iter().enumerate() {
                let bits = numeric_to_raw_bytes(vm, element_type, value.to_number(vm).must(), true);
                block.store(offset + index * size, size, bits);
            }
            return true;
        }

        // SAFETY: This thread owns the checked target range and the conversions
        //         below cannot run script or access the same buffer.
        let bytes = unsafe { &mut *block.unshared_bytes(offset, size, values.len()) };
        if element_type.is_bigint() {
            for (slot, &value) in bytemuck::cast_slice_mut(bytes).iter_mut().zip(values) {
                *slot = crate::runtime::big_int_algorithms::to_u64(value.as_bigint().big_integer());
            }
        } else {
            write_numbers(bytes, element_type, values, Value::as_f64, |value| {
                if value.is_int32() {
                    value.as_i32()
                } else {
                    value_conversions::to_i32(value.as_f64())
                }
            });
        }
        true
    }

    pub fn is_external(&self) -> bool {
        self.data_block.borrow().is_external()
    }

    pub fn is_caged(&self) -> bool {
        self.data_block.borrow().is_caged()
    }

    pub fn shares_storage_with(&self, other: &ArrayBuffer) -> bool {
        self.data_block.borrow().shares_storage_with(&other.data_block.borrow())
    }

    pub fn data_offset(&self) -> usize {
        self.data_block.borrow().offset()
    }

    // Detaches this ArrayBuffer and returns its underlying DataBlock for use in a TransferArrayBuffer-like operation.
    // If detach fails, the underlying storage is left untouched. External storage is returned as a copy.
    pub fn detach_and_take_data_block(&self, vm: &Vm) -> ThrowCompletionOr<DataBlock> {
        assert!(!self.is_shared_array_buffer());

        if !same_value(self.detach_key(), Value::UNDEFINED) {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::DetachKeyMismatch,
                &[&Value::UNDEFINED, &self.detach_key()],
            );
        }

        let copy_of_external_storage = if self.is_external() {
            let byte_length = self.byte_length();
            let Ok(storage) =
                allocate_or_retry_after_gc(vm.heap(), || OwnedBackingStore::create_uninitialized(byte_length))
            else {
                return vm.throw_completion(
                    ErrorKind::RangeError,
                    ErrorType::NotEnoughMemoryToAllocate,
                    &[&byte_length],
                );
            };
            let copy = DataBlock::new(storage, Shared::No);
            self.copy_data_to_block(&copy, 0, 0, byte_length);
            Some(copy)
        } else {
            None
        };

        let old_external_memory_size = self.external_memory_size();
        let is_shared = self.data_block.borrow().is_shared;
        let block = self.data_block.replace(DataBlock::empty(is_shared));
        self.update_shared_store_data_offset();
        self.invalidate_cached_typed_array_view_offsets(vm);
        self.account_external_memory_change(vm, old_external_memory_size, 0);
        Ok(copy_of_external_storage.unwrap_or(block))
    }

    // [[ArrayBufferMaxByteLength]]
    pub fn max_byte_length(&self) -> usize {
        self.max_byte_length
            .get()
            .expect("the ArrayBuffer has an [[ArrayBufferMaxByteLength]]")
    }

    /// Makes the buffer resizable, or growable if it is shared. Only views of fixed-length buffers cache the offset of
    /// the data, so the views that did stop doing so.
    pub fn set_max_byte_length(&self, vm: &Vm, max_byte_length: usize) {
        self.max_byte_length.set(Some(max_byte_length));
        self.update_shared_store_data_offset();
        self.invalidate_cached_typed_array_view_offsets(vm);
    }

    fn account_external_memory_change(
        &self,
        vm: &Vm,
        old_external_memory_size: usize,
        new_external_memory_size: usize,
    ) {
        // NB: LibGC keeps the sizes of old buffers until their cards get dirty.
        // SAFETY: The cell is live and of the heap of this thread.
        unsafe { libgc_api::member::remember(self) };
        if new_external_memory_size > old_external_memory_size {
            vm.heap()
                .did_allocate_external_memory(new_external_memory_size - old_external_memory_size);
            return;
        }

        vm.heap()
            .did_free_external_memory(old_external_memory_size - new_external_memory_size);
    }

    // Used by allocate_array_buffer() to attach the data block after construction
    pub fn set_data_block(&self, vm: &Vm, block: DataBlock) {
        let old_external_memory_size = self.external_memory_size();
        let old_data_offset = self.data_offset();
        drop(self.data_block.replace(block));
        self.update_shared_store_data_offset();
        if self.data_offset() != old_data_offset {
            self.invalidate_cached_typed_array_view_offsets(vm);
        }
        self.account_external_memory_change(vm, old_external_memory_size, self.external_memory_size());
    }

    pub fn did_change_data_block_capacity(&self, vm: &Vm, old_external_memory_size: usize) {
        self.account_external_memory_change(vm, old_external_memory_size, self.external_memory_size());
    }

    pub fn try_resize(
        &self,
        vm: &Vm,
        new_size: usize,
        zero_fill_new_bytes: ZeroFillNewBytes,
    ) -> Result<(), OutOfMemory> {
        // NB: A block over the storage of another buffer is not resized itself. The runtime resizes the other buffer,
        //     whose new size such a block has as long as it has no fixed byte length.
        let owner_of_aliased_storage = match &self.data_block.borrow().byte_buffer {
            DataBlockStorage::External(storage) => storage.array_buffer_owning_the_storage(),
            _ => None,
        };
        if let Some(owner) = owner_of_aliased_storage {
            return owner.try_resize(vm, new_size, zero_fill_new_bytes);
        }

        let old_external_memory_size = self.external_memory_size();
        let old_data_offset = self.data_offset();
        self.data_block
            .borrow_mut(vm)
            .try_resize(new_size, zero_fill_new_bytes)?;
        if self.data_offset() != old_data_offset {
            self.invalidate_cached_typed_array_view_offsets(vm);
        }
        self.did_change_data_block_capacity(vm, old_external_memory_size);
        Ok(())
    }

    pub fn try_ensure_capacity(&self, vm: &Vm, new_capacity: usize) -> Result<(), OutOfMemory> {
        // AD-HOC: See MAX_ARRAY_BUFFER_BYTE_LENGTH.
        if new_capacity > MAX_ARRAY_BUFFER_BYTE_LENGTH {
            return Err(OutOfMemory);
        }

        let old_external_memory_size = self.external_memory_size();
        let old_data_offset = self.data_offset();
        allocate_or_retry_after_gc(vm.heap(), || {
            self.data_block.borrow_mut(vm).try_ensure_capacity(new_capacity)
        })?;
        if self.data_offset() != old_data_offset {
            self.invalidate_cached_typed_array_view_offsets(vm);
        }
        self.did_change_data_block_capacity(vm, old_external_memory_size);
        Ok(())
    }

    pub fn detach_key(&self) -> Value {
        self.detach_key.get()
    }

    pub fn set_detach_key(&self, detach_key: Value) {
        self.detach_key.set(detach_key);
    }

    pub fn detach_buffer(&self, vm: &Vm) {
        let old_external_memory_size = self.external_memory_size();
        self.invalidate_cached_typed_array_view_offsets(vm);
        let is_shared = self.data_block.borrow().is_shared;
        drop(self.data_block.replace(DataBlock::empty(is_shared)));
        self.update_shared_store_data_offset();
        self.account_external_memory_change(vm, old_external_memory_size, 0);
    }

    // 25.1.3.4 IsDetachedBuffer ( arrayBuffer ), https://tc39.es/ecma262/#sec-isdetachedbuffer
    pub fn is_detached(&self) -> bool {
        // 1. If arrayBuffer.[[ArrayBufferData]] is null, return true.
        // 2. Return false.
        matches!(self.data_block.borrow().byte_buffer, DataBlockStorage::Empty)
    }

    // 25.1.3.9 IsFixedLengthArrayBuffer ( arrayBuffer ), https://tc39.es/ecma262/#sec-isfixedlengtharraybuffer
    pub fn is_fixed_length(&self) -> bool {
        // 1. If arrayBuffer has an [[ArrayBufferMaxByteLength]] internal slot, return false.
        // 2. Return true.
        self.max_byte_length.get().is_none()
    }

    fn register_cached_view(&self, view: GcWeak<Object>) {
        let mut cached_views = self.cached_views.borrow_mut();
        // NB: Views that died stay in the list until it is full, which keeps registering amortized constant time.
        if cached_views.len() == cached_views.capacity() {
            cached_views.retain(|view| view.get().is_some());
        }
        cached_views.push(view);
    }

    #[inline]
    fn invalidate_cached_typed_array_view_offsets(&self, vm: &Vm) {
        // NB: A new buffer has no views yet.
        if !self.cached_views.borrow().is_empty() {
            self.invalidate_cached_typed_array_view_offsets_of_views(vm);
        }
    }

    #[inline(never)]
    fn invalidate_cached_typed_array_view_offsets_of_views(&self, vm: &Vm) {
        let cached_views = self.cached_views.replace(CachedViews::new());
        for view in cached_views.iter().filter_map(GcWeak::get) {
            // NB: A typed array may view another buffer by now, with which it registered then.
            if let Some((window, buffer)) = ViewWindow::of_view(&view)
                && core::ptr::eq(buffer.as_ptr(), self)
            {
                window.invalidate_cached_data_offset(vm, view);
            }
        }
    }

    /// Sets `shared_store_data_offset` from the data block and the length. The code that replaces the data block or
    /// makes the buffer growable calls this. Only the views of a fixed-length buffer have a length that is never auto,
    /// which compiled code reads as the length of a view whose data it reaches through this offset.
    fn update_shared_store_data_offset(&self) {
        let data_block = self.data_block.borrow();
        let offset = if data_block.is_in_shared_store() && self.is_fixed_length() {
            data_block.offset()
        } else {
            TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID
        };
        self.shared_store_data_offset.set(offset);
    }

    /// The offset in the cage of the data at `byte_offset` of this buffer, which a view at that offset may cache, if
    /// it may cache one (see `can_cache_typed_array_view_data_offset()`).
    fn cacheable_view_data_offset(&self, byte_offset: usize) -> Option<usize> {
        if !self.can_cache_typed_array_view_data_offset() {
            return None;
        }
        let data_offset = self.data_offset();
        if data_offset == INVALID_DATA_OFFSET {
            return None;
        }
        Some(
            data_offset
                .checked_add(byte_offset)
                .expect("the cached data offset does not overflow"),
        )
    }

    pub fn can_cache_typed_array_view_data_offset(&self) -> bool {
        let data_block = self.data_block.borrow();
        // NB: The views of a fixed-length Shared Data Block in a shared store stay on the atomic slow path, and so do
        //     those of such a block that the runtime owns instead, as a clone of one that lost its store does.
        let stands_in_for_shared_store =
            matches!(data_block.byte_buffer, DataBlockStorage::Owned(_)) && data_block.is_shared == Shared::Yes;
        !matches!(data_block.byte_buffer, DataBlockStorage::Empty)
            && self.is_fixed_length()
            && data_block.is_caged()
            && !data_block.is_in_shared_store()
            && !stands_in_for_shared_store
    }

    // 25.2.2.2 IsSharedArrayBuffer ( obj ), https://tc39.es/ecma262/#sec-issharedarraybuffer
    pub fn is_shared_array_buffer(&self) -> bool {
        let data_block = self.data_block.borrow();
        // 1. Let bufferData be obj.[[ArrayBufferData]].
        // 2. If bufferData is null, return false.
        if matches!(data_block.byte_buffer, DataBlockStorage::Empty) {
            return false;
        }
        // 3. If bufferData is a Data Block, return false.
        // 4. Assert: bufferData is a Shared Data Block.
        // 5. Return true.
        data_block.is_shared == Shared::Yes
    }

    // 25.1.3.16 GetValueFromBuffer ( arrayBuffer, byteIndex, type, isTypedArray, order [ , isLittleEndian ] ), https://tc39.es/ecma262/#sec-getvaluefrombuffer
    pub fn get_value(
        &self,
        vm: &Vm,
        byte_index: usize,
        element_type: ElementType,
        is_typed_array: bool,
        order: Order,
        is_little_endian: bool,
    ) -> Value {
        let raw_value = {
            let data_block = self.data_block.borrow();

            // 1. Assert: IsDetachedBuffer(arrayBuffer) is false.
            assert!(!matches!(data_block.byte_buffer, DataBlockStorage::Empty));

            // 2. Assert: There are sufficient bytes in arrayBuffer starting at byteIndex to represent a value of type.
            assert!(byte_index <= data_block.size());
            assert!(element_type.size() <= data_block.size() - byte_index);

            // 3. Let block be arrayBuffer.[[ArrayBufferData]].
            // 4. Let elementSize be the Element Size value specified in Table 70 for Element Type type.
            let element_size = element_type.size();

            // 5. If IsSharedArrayBuffer(arrayBuffer) is true, then
            if data_block.is_shared == Shared::Yes {
                // a. Let execution be the [[CandidateExecution]] field of the surrounding agent's Agent Record.
                // b. Let eventsRecord be the Agent Events Record of execution.[[EventsRecords]] whose [[AgentSignifier]] is AgentSignifier().
                // c. If isTypedArray is true and IsNoTearConfiguration(type, order) is true, let noTear be true; otherwise let noTear be false.
                // d. Let rawValue be a List of length elementSize whose elements are nondeterministically chosen byte values.
                // e. NOTE: In implementations, rawValue is the result of a non-atomic or atomic read instruction on the underlying hardware. The nondeterminism is a semantic prescription of the memory model to describe observable behaviour of hardware with weak consistency.
                // f. Let readEvent be ReadSharedMemory { [[Order]]: order, [[NoTear]]: noTear, [[Block]]: block, [[ByteIndex]]: byteIndex, [[ElementSize]]: elementSize }.
                // g. Append readEvent to eventsRecord.[[EventList]].
                // h. Append Chosen Value Record { [[Event]]: readEvent, [[ChosenValue]]: rawValue } to execution.[[ChosenValues]].
                // AD-HOC: We don't model the abstract memory model (candidate execution, event list, chosen values). Instead,
                //         we realize the read directly on the shared block with an atomic load: sequentially consistent for
                //         SeqCst order (Atomics.load), and relaxed for a typed-array element read — which the memory model
                //         requires to be tear-free (NoTear) for integer element types, and which a relaxed atomic provides
                //         without the UB of a non-atomic read racing another agent's write. A DataView read may be unaligned,
                //         and the model permits it to tear — so it takes the plain read of the non-shared case.
                if order == Order::SeqCst || is_typed_array {
                    let ordering = if order == Order::SeqCst {
                        Ordering::SeqCst
                    } else {
                        Ordering::Relaxed
                    };
                    data_block.atomic_load(byte_index, element_size, ordering)
                } else {
                    data_block.load(byte_index, element_size)
                }
            }
            // 6. Else,
            else {
                // a. Let rawValue be a List whose elements are bytes from block at indices in the interval from byteIndex (inclusive) to byteIndex + elementSize (exclusive).
                data_block.load(byte_index, element_size)
            }
        };

        // 7. Assert: The number of elements in rawValue is elementSize.

        // 8. If isLittleEndian is not present, set isLittleEndian to the value of the [[LittleEndian]] field of the surrounding agent's Agent Record.
        //    NOTE: Done by default parameter at declaration of this function.

        // 9. Return RawBytesToNumeric(type, rawValue, isLittleEndian).
        raw_bytes_to_numeric(vm, element_type, raw_value, is_little_endian)
    }

    // 25.1.3.18 SetValueInBuffer ( arrayBuffer, byteIndex, type, value, isTypedArray, order [ , isLittleEndian ] ), https://tc39.es/ecma262/#sec-setvalueinbuffer
    #[allow(clippy::too_many_arguments, reason = "the operation takes the spec's arguments")]
    pub fn set_value(
        &self,
        vm: &Vm,
        byte_index: usize,
        element_type: ElementType,
        value: Value,
        is_typed_array: bool,
        order: Order,
        is_little_endian: bool,
    ) {
        let data_block = self.data_block.borrow();

        // 1. Assert: IsDetachedBuffer(arrayBuffer) is false.
        assert!(!matches!(data_block.byte_buffer, DataBlockStorage::Empty));

        // 2. Assert: There are sufficient bytes in arrayBuffer starting at byteIndex to represent a value of type.
        assert!(byte_index <= data_block.size());
        assert!(element_type.size() <= data_block.size() - byte_index);

        // 3. Assert: value is a BigInt if IsBigIntElementType(type) is true; otherwise, value is a Number.
        if element_type.is_bigint() {
            assert!(value.is_bigint());
        } else {
            assert!(value.is_number());
        }

        // FIXME: 5. Let elementSize be the Element Size value specified in Table 70 for Element Type type.

        // 6. If isLittleEndian is not present, set isLittleEndian to the value of the [[LittleEndian]] field of the surrounding agent's Agent Record.
        //    NOTE: Done by default parameter at declaration of this function.

        // 7. Let rawBytes be NumericToRawBytes(type, value, isLittleEndian).
        let raw_bytes = numeric_to_raw_bytes(vm, element_type, value, is_little_endian);
        let element_size = element_type.size();

        // 8. If IsSharedArrayBuffer(arrayBuffer) is true, then
        if data_block.is_shared == Shared::Yes {
            // a. Let execution be the [[CandidateExecution]] field of the surrounding agent's Agent Record.
            // b. Let eventsRecord be the Agent Events Record of execution.[[EventsRecords]] whose [[AgentSignifier]] is AgentSignifier().
            // c. If isTypedArray is true and IsNoTearConfiguration(type, order) is true, let noTear be true; otherwise let noTear be false.
            // d. Append WriteSharedMemory { [[Order]]: order, [[NoTear]]: noTear, [[Block]]: block, [[ByteIndex]]: byteIndex, [[ElementSize]]: elementSize, [[Payload]]: rawBytes } to eventsRecord.[[EventList]].
            // AD-HOC: We don't model the abstract memory model (candidate execution, event list). Instead, we realize the
            //         write directly on the shared block with an atomic store: sequentially consistent for SeqCst order
            //         (Atomics.store), and relaxed for a typed-array element write — which the memory model requires to be
            //         tear-free (NoTear) for integer element types, and which a relaxed atomic provides without the UB of a
            //         non-atomic write racing another agent. A DataView write may be unaligned, and the model permits it to
            //         tear — so it takes the plain write of the non-shared case.
            if order == Order::SeqCst || is_typed_array {
                let ordering = if order == Order::SeqCst {
                    Ordering::SeqCst
                } else {
                    Ordering::Relaxed
                };
                data_block.atomic_store(byte_index, element_size, raw_bytes, ordering);
            } else {
                data_block.store(byte_index, element_size, raw_bytes);
            }
        }
        // 9. Else,
        else {
            // a. Store the individual bytes of rawBytes into block, starting at block[byteIndex].
            data_block.store(byte_index, element_size, raw_bytes);
        }

        // 10. Return unused.
    }

    // 25.1.3.19 GetModifySetValueInBuffer ( arrayBuffer, byteIndex, type, value, op [ , isLittleEndian ] ), https://tc39.es/ecma262/#sec-getmodifysetvalueinbuffer
    pub fn get_modify_set_value(
        &self,
        vm: &Vm,
        byte_index: usize,
        element_type: ElementType,
        value: Value,
        operation: ReadWriteModifyOperation,
        is_little_endian: bool,
    ) -> Value {
        let raw_bytes = numeric_to_raw_bytes(vm, element_type, value, is_little_endian);

        // The operation performs the read-modify-write atomically on the live buffer bytes (which may be shared cross-agent
        // memory), and returns the bytes that were read.
        let raw_bytes_read =
            self.data_block
                .borrow()
                .atomic_read_modify_write(byte_index, element_type.size(), operation, raw_bytes);

        raw_bytes_to_numeric(vm, element_type, raw_bytes_read, is_little_endian)
    }

    /// A sequentially consistent compare-exchange on the live block, which returns the bytes it read: the
    /// AtomicCompareExchangeInSharedBlock of Atomics.compareExchange, and its plain read-compare-store for a block
    /// that is not shared.
    pub fn atomic_compare_exchange(
        &self,
        byte_index: usize,
        element_size: usize,
        expected_bytes: u64,
        replacement_bytes: u64,
    ) -> u64 {
        self.data_block
            .borrow()
            .atomic_compare_exchange(byte_index, element_size, expected_bytes, replacement_bytes)
    }

    /// waiter_list::atomic_wait() on the word at `byte_index`.
    pub fn atomic_wait(
        &self,
        byte_index: usize,
        expected: u64,
        size: usize,
        timeout: Option<Duration>,
        waiter: &Arc<AgentWaiter>,
    ) -> AtomicWaitResult {
        // NB: The data block stays borrowed while the agent waits, since the agent is the only one that could change it.
        let data_block = self.data_block.borrow();
        let word = match size {
            4 => WaitWord::Word32(data_block.atomic_at(byte_index)),
            8 => WaitWord::Word64(data_block.atomic_at(byte_index)),
            _ => unreachable!("Atomics.wait waits on 4-byte or 8-byte elements"),
        };
        waiter_list::atomic_wait(word, expected, timeout, waiter)
    }

    pub fn atomic_wait_async(
        &self,
        byte_index: usize,
        expected: u64,
        size: usize,
        immediate_timeout: bool,
        waiter: &Arc<waiter_list::AsyncWaiter>,
    ) -> Option<AtomicWaitResult> {
        let data_block = self.data_block.borrow();
        let word = match size {
            4 => WaitWord::Word32(data_block.atomic_at(byte_index)),
            8 => WaitWord::Word64(data_block.atomic_at(byte_index)),
            _ => unreachable!("atomic waits require a 4-byte or 8-byte element"),
        };
        waiter_list::atomic_wait_async(word, expected, immediate_timeout, waiter)
    }

    /// waiter_list::atomic_notify() on the word at `byte_index`.
    pub fn atomic_notify(&self, byte_index: usize, max_count: usize) -> usize {
        // NB: Waiters of both sizes are on the list of the address of their word.
        waiter_list::atomic_notify(self.data_block.borrow().atomic_at::<AtomicU32>(byte_index), max_count)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ElementOrder {
    Forward,
    Reversed,
}

/// Copy the given indices between two distinct arrays of the same type.
/// On shared storage each read and write must access a whole element.
pub(super) fn copy_typed_array_values(
    source: &TypedArrayBase,
    target: &TypedArrayBase,
    indices: Range<usize>,
    order: ElementOrder,
) {
    debug_assert_eq!(source.kind(), target.kind());
    if indices.is_empty() {
        return;
    }
    let size = source.element_size();
    let count = indices.len();
    let source_offset = source.byte_offset() + indices.start * size;
    let target_offset = target.byte_offset() + indices.start * size;
    let source = source.viewed_array_buffer();
    let target = target.viewed_array_buffer();
    if !source.is_shared_array_buffer() && !target.is_shared_array_buffer() {
        source.copy_data_to(&target, source_offset, target_offset, count * size);
        if order == ElementOrder::Reversed {
            target.reverse_elements(target_offset, size, count);
        }
        return;
    }

    let source = source.data_block.borrow();
    let target = target.data_block.borrow();
    with_atomic_word!(size, |Word| {
        let from = source.atomic_slice::<Word>(source_offset, count);
        let to = target.atomic_slice::<Word>(target_offset, count);
        let copy = |(from, to): (&Word, &Word)| to.store(from.load(Ordering::Relaxed), Ordering::Relaxed);
        match order {
            ElementOrder::Forward => from.iter().zip(to).for_each(copy),
            ElementOrder::Reversed => from.iter().rev().zip(to).for_each(copy),
        }
    });
}

/// The largest byte length of a buffer. Every byte of a buffer this long can be indexed by a Uint8Array, whose element
/// indices are u32s.
pub const MAX_ARRAY_BUFFER_BYTE_LENGTH: usize = 1 << 32;

fn exceeds_max_array_buffer_byte_length(size: usize, capacity: Option<usize>) -> bool {
    capacity.unwrap_or(size).max(size) > MAX_ARRAY_BUFFER_BYTE_LENGTH
}

/// Why CreateByteDataBlock or CreateSharedByteDataBlock throws a RangeError.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataBlockError {
    /// The length is too large for a Data Block.
    InvalidLength,
    /// A Data Block of the length, or of its capacity, cannot be allocated.
    NotEnoughMemory(usize),
}

impl DataBlockError {
    /// Throws the RangeError of a Data Block of a buffer of `kind` ("array buffer" or "shared array buffer").
    fn throw<T>(self, vm: &Vm, kind: &str) -> ThrowCompletionOr<T> {
        match self {
            DataBlockError::InvalidLength => {
                vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&kind])
            }
            DataBlockError::NotEnoughMemory(size) => {
                vm.throw_completion(ErrorKind::RangeError, ErrorType::NotEnoughMemoryToAllocate, &[&size])
            }
        }
    }
}

// 6.2.9.1 CreateByteDataBlock ( size ), https://tc39.es/ecma262/#sec-createbytedatablock
pub fn create_byte_data_block(vm: &Vm, size: usize, capacity: Option<usize>) -> ThrowCompletionOr<DataBlock> {
    try_create_byte_data_block(vm, size, capacity).or_else(|error| error.throw(vm, "array buffer"))
}

/// CreateByteDataBlock, with the RangeError it throws as an error value.
fn try_create_byte_data_block(vm: &Vm, size: usize, capacity: Option<usize>) -> Result<DataBlock, DataBlockError> {
    // 1. If size > 2^53 - 1, throw a RangeError exception.
    if size as f64 > MAX_ARRAY_LIKE_INDEX {
        return Err(DataBlockError::InvalidLength);
    }
    if let Some(capacity) = capacity
        && capacity as f64 > MAX_ARRAY_LIKE_INDEX
    {
        return Err(DataBlockError::InvalidLength);
    }

    // AD-HOC: See MAX_ARRAY_BUFFER_BYTE_LENGTH.
    if exceeds_max_array_buffer_byte_length(size, capacity) {
        return Err(DataBlockError::InvalidLength);
    }

    // 2. Let db be a new Data Block value consisting of size bytes. If it is impossible to create such a Data Block, throw a RangeError exception.
    // 3. Set all of the bytes of db to 0.
    let data_block = allocate_or_retry_after_gc(vm.heap(), || match capacity {
        Some(capacity) => OwnedBackingStore::create_zeroed_with_capacity(size, capacity),
        None => OwnedBackingStore::create_zeroed(size),
    });
    let Ok(data_block) = data_block else {
        return Err(DataBlockError::NotEnoughMemory(capacity.unwrap_or(size)));
    };

    // 4. Return db.
    Ok(DataBlock::new(data_block, Shared::No))
}

// FIXME: The returned DataBlock is not shared in the sense that the standard specifies it.
// 6.2.9.2 CreateSharedByteDataBlock ( size ), https://tc39.es/ecma262/#sec-createsharedbytedatablock
fn create_shared_byte_data_block(vm: &Vm, size: usize, capacity: Option<usize>) -> ThrowCompletionOr<DataBlock> {
    try_create_shared_byte_data_block(vm, size, capacity).or_else(|error| error.throw(vm, "shared array buffer"))
}

/// CreateSharedByteDataBlock, with the RangeError it throws as an error value.
fn try_create_shared_byte_data_block(
    vm: &Vm,
    size: usize,
    capacity: Option<usize>,
) -> Result<DataBlock, DataBlockError> {
    // AD-HOC: See MAX_ARRAY_BUFFER_BYTE_LENGTH.
    if exceeds_max_array_buffer_byte_length(size, capacity) {
        return Err(DataBlockError::InvalidLength);
    }

    let capacity = capacity.unwrap_or(size);

    // AD-HOC: A fixed-length shared Data Block is a store that the agents of the process share, so that the
    //         SharedArrayBuffer is genuinely shared with agents on other threads, rather than copied. A growable shared
    //         Data Block (capacity > size) is owned by its heap, so a growable SharedArrayBuffer reaches another thread
    //         as a copy.
    if capacity == size && size > 0 {
        // AD-HOC: Cap the shared allocation, as Chromium caps its shared regions at INT_MAX.
        if size > i32::MAX as usize {
            return Err(DataBlockError::InvalidLength);
        }

        let block = allocate_or_retry_after_gc(vm.heap(), || Ok(DataBlock::shared(SharedBackingStore::create(size)?)));
        return block.map_err(|_| DataBlockError::NotEnoughMemory(size));
    }

    // 1. Let db be a new Shared Data Block value consisting of size bytes. If it is impossible to create such a Shared Data Block, throw a RangeError exception.
    let data_block = allocate_or_retry_after_gc(vm.heap(), || {
        OwnedBackingStore::create_zeroed_with_capacity(size, capacity)
    });
    let Ok(data_block) = data_block else {
        return Err(DataBlockError::NotEnoughMemory(capacity));
    };

    // 2. Let execution be the [[CandidateExecution]] field of the surrounding agent's Agent Record.
    // 3. Let eventsRecord be the Agent Events Record of execution.[[EventsRecords]] whose [[AgentSignifier]] is AgentSignifier().
    // 4. Let zero be « 0 ».
    // 5. For each index i of db, do
    // a. Append WriteSharedMemory { [[Order]]: init, [[NoTear]]: true, [[Block]]: db, [[ByteIndex]]: i, [[ElementSize]]: 1, [[Payload]]: zero } to eventsRecord.[[EventList]].
    // 6. Return db.
    Ok(DataBlock::new(data_block, Shared::Yes))
}

// 6.2.9.3 CopyDataBlockBytes ( toBlock, toIndex, fromBlock, fromIndex, count ), https://tc39.es/ecma262/#sec-copydatablockbytes

// 25.1.3.1 AllocateArrayBuffer ( constructor, byteLength [ , maxByteLength ] ), https://tc39.es/ecma262/#sec-allocatearraybuffer
pub fn allocate_array_buffer(
    vm: &Vm,
    constructor: Gc<FunctionObject>,
    byte_length: usize,
    max_byte_length: Option<usize>,
) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
    let realm = vm.current_realm().expect("AllocateArrayBuffer runs in a realm");

    // 1. Let slots be « [[ArrayBufferData]], [[ArrayBufferByteLength]], [[ArrayBufferDetachKey]] ».

    // 2. If maxByteLength is present and maxByteLength is not empty, let allocatingResizableBuffer be true; otherwise let allocatingResizableBuffer be false.

    // 3. If allocatingResizableBuffer is true, then
    if let Some(max_byte_length) = max_byte_length {
        // a. If byteLength > maxByteLength, throw a RangeError exception.
        if byte_length > max_byte_length {
            return vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::ByteLengthExceedsMaxByteLength,
                &[&byte_length, &max_byte_length],
            );
        }

        // b. Append [[ArrayBufferMaxByteLength]] to slots.
    }

    // 4. Let obj be ? OrdinaryCreateFromConstructor(constructor, "%ArrayBuffer.prototype%", slots).
    let object = ordinary_create_from_constructor_of(
        vm,
        realm,
        constructor,
        Intrinsics::array_buffer_prototype,
        |_, prototype| ArrayBuffer::new(vm, realm, Shared::No, prototype),
    )?;

    // 5. Let block be ? CreateByteDataBlock(byteLength).
    let block = create_byte_data_block(vm, byte_length, max_byte_length)?;

    // 6. Set obj.[[ArrayBufferData]] to block.
    object.set_data_block(vm, block);

    // 7. Set obj.[[ArrayBufferByteLength]] to byteLength.

    // 8. If allocatingResizableBuffer is true, then
    if let Some(max_byte_length) = max_byte_length {
        // a. If it is not possible to create a Data Block block consisting of maxByteLength bytes, throw a RangeError exception.
        // b. NOTE: Resizable ArrayBuffers are designed to be implementable with in-place growth. Implementations may throw if, for example, virtual memory cannot be reserved up front.

        // c. Set obj.[[ArrayBufferMaxByteLength]] to maxByteLength.
        object.set_max_byte_length(vm, max_byte_length);
    }

    // 9. Return obj.
    Ok(object)
}

/// `new ArrayBuffer(byteLength)`, or `new SharedArrayBuffer(byteLength)` for `Shared::Yes`, of `constructor`, that
/// constructor of `realm`, being its own NewTarget, for a byteLength whose ToIndex runs no code, as JIT code takes it:
/// the buffer that AllocateArrayBuffer or AllocateSharedArrayBuffer makes, zeroed, or None, having made nothing
/// observable, where they throw.
#[cfg(feature = "jit")]
pub(crate) fn construct_array_buffer_of_length(
    vm: &Vm,
    realm: Gc<Realm>,
    constructor: Gc<Object>,
    is_shared: Shared,
    byte_length: usize,
) -> Option<Gc<ArrayBuffer>> {
    let block = match is_shared {
        Shared::No => try_create_byte_data_block(vm, byte_length, None),
        Shared::Yes => try_create_shared_byte_data_block(vm, byte_length, Some(byte_length)),
    }
    .ok()?;
    // NB: The Get of "prototype" in OrdinaryCreateFromConstructor runs no code: the constructors have it as an own
    //     data property, which is neither writable nor configurable.
    let metadata = constructor.shape().lookup(&NAMES.prototype)?;
    let prototype = constructor.get_direct(metadata.offset);
    if !prototype.is_object() {
        return None;
    }
    let object = realm.create_object(vm, |_| ArrayBuffer::new(vm, realm, is_shared, prototype.as_object()));
    object.set_data_block(vm, block);
    Some(object)
}

// 25.1.3.3 ArrayBufferCopyAndDetach ( arrayBuffer, newLength, preserveResizability ), https://tc39.es/ecma262/#sec-arraybuffercopyanddetach
pub fn array_buffer_copy_and_detach(
    vm: &Vm,
    array_buffer: Gc<ArrayBuffer>,
    new_length: Value,
    preserve_resizability: PreserveResizability,
) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
    let realm = vm.current_realm().expect("ArrayBufferCopyAndDetach runs in a realm");

    // 1. Perform ? RequireInternalSlot(arrayBuffer, [[ArrayBufferData]]).

    // 2. If IsSharedArrayBuffer(arrayBuffer) is true, throw a TypeError exception.
    if array_buffer.is_shared_array_buffer() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::SharedArrayBuffer, &[]);
    }

    // 3. If newLength is undefined, then
    //     a. Let newByteLength be arrayBuffer.[[ArrayBufferByteLength]].
    // 4. Else,
    //     a. Let newByteLength be ? ToIndex(newLength).
    let new_byte_length = if new_length.is_undefined() {
        array_buffer.byte_length()
    } else {
        new_length.to_index(vm)? as usize
    };

    // 5. If IsDetachedBuffer(arrayBuffer) is true, throw a TypeError exception.
    if array_buffer.is_detached() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::DetachedArrayBuffer, &[]);
    }

    // 6. If preserveResizability is PRESERVE-RESIZABILITY and IsFixedLengthArrayBuffer(arrayBuffer) is false, then
    let new_max_byte_length =
        if preserve_resizability == PreserveResizability::PreserveResizability && !array_buffer.is_fixed_length() {
            // a. Let newMaxByteLength be arrayBuffer.[[ArrayBufferMaxByteLength]].
            Some(array_buffer.max_byte_length())
        }
        // 7. Else,
        else {
            // a. Let newMaxByteLength be EMPTY.
            None
        };

    // 8. If arrayBuffer.[[ArrayBufferDetachKey]] is not undefined, throw a TypeError exception.
    if !array_buffer.detach_key().is_undefined() {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::DetachKeyMismatch,
            &[&array_buffer.detach_key(), &Value::UNDEFINED],
        );
    }

    // 9. Let newBuffer be ? AllocateArrayBuffer(%ArrayBuffer%, newByteLength, newMaxByteLength).
    let new_buffer = allocate_array_buffer(
        vm,
        realm.intrinsics().array_buffer_constructor(vm),
        new_byte_length,
        new_max_byte_length,
    )?;

    // 10. Let copyLength be min(newByteLength, arrayBuffer.[[ArrayBufferByteLength]]).
    let copy_length = new_byte_length.min(array_buffer.byte_length());

    // 11. Let fromBlock be arrayBuffer.[[ArrayBufferData]].
    // 12. Let toBlock be newBuffer.[[ArrayBufferData]].
    // 13. Perform CopyDataBlockBytes(toBlock, 0, fromBlock, 0, copyLength).
    // 14. NOTE: Neither creation of the new Data Block nor copying from the old Data Block are observable. Implementations may implement this method as a zero-copy move or a realloc.
    array_buffer.copy_data_to(&new_buffer, 0, 0, copy_length);

    // 15. Perform ! DetachArrayBuffer(arrayBuffer).
    detach_array_buffer(vm, array_buffer, None).must();

    // 16. Return newBuffer.
    Ok(new_buffer)
}

// 25.1.3.5 DetachArrayBuffer ( arrayBuffer [ , key ] ), https://tc39.es/ecma262/#sec-detacharraybuffer
pub fn detach_array_buffer(vm: &Vm, array_buffer: Gc<ArrayBuffer>, key: Option<Value>) -> ThrowCompletionOr<()> {
    // 1. Assert: IsSharedArrayBuffer(arrayBuffer) is false.
    assert!(!array_buffer.is_shared_array_buffer());

    // 2. If key is not present, set key to undefined.
    let key = key.unwrap_or(Value::UNDEFINED);

    // 3. If SameValue(arrayBuffer.[[ArrayBufferDetachKey]], key) is false, throw a TypeError exception.
    if !same_value(array_buffer.detach_key(), key) {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::DetachKeyMismatch,
            &[&key, &array_buffer.detach_key()],
        );
    }

    // 4. Set arrayBuffer.[[ArrayBufferData]] to null.
    // 5. Set arrayBuffer.[[ArrayBufferByteLength]] to 0.
    array_buffer.detach_buffer(vm);

    // 6. Return unused.
    Ok(())
}

// 25.1.3.6 CloneArrayBuffer ( srcBuffer, srcByteOffset, srcLength, cloneConstructor ), https://tc39.es/ecma262/#sec-clonearraybuffer
pub fn clone_array_buffer(
    vm: &Vm,
    source_buffer: Gc<ArrayBuffer>,
    source_byte_offset: usize,
    source_length: usize,
) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
    let realm = vm.current_realm().expect("CloneArrayBuffer runs in a realm");

    // 1. Assert: IsDetachedBuffer(srcBuffer) is false.
    assert!(!source_buffer.is_detached());

    // 2. Let targetBuffer be ? AllocateArrayBuffer(%ArrayBuffer%, srcLength).
    let target_buffer =
        allocate_array_buffer(vm, realm.intrinsics().array_buffer_constructor(vm), source_length, None)?;

    // 3. Let srcBlock be srcBuffer.[[ArrayBufferData]].
    // 4. Let targetBlock be targetBuffer.[[ArrayBufferData]].
    // 5. Perform CopyDataBlockBytes(targetBlock, 0, srcBlock, srcByteOffset, srcLength).
    source_buffer.copy_data_to(&target_buffer, source_byte_offset, 0, source_length);

    // 6. Return targetBuffer.
    Ok(target_buffer)
}

// 25.1.3.7 GetArrayBufferMaxByteLengthOption ( options ), https://tc39.es/ecma262/#sec-getarraybuffermaxbytelengthoption
pub fn get_array_buffer_max_byte_length_option(vm: &Vm, options: Value) -> ThrowCompletionOr<Option<usize>> {
    // 1. If options is not an Object, return empty.
    if !options.is_object() {
        return Ok(None);
    }

    // 2. Let maxByteLength be ? Get(options, "maxByteLength").
    let max_byte_length = options.as_object().get(vm, &NAMES.maxByteLength)?;

    // 3. If maxByteLength is undefined, return empty.
    if max_byte_length.is_undefined() {
        return Ok(None);
    }

    // 4. Return ? ToIndex(maxByteLength).
    Ok(Some(max_byte_length.to_index(vm)? as usize))
}

// 25.2.2.1 AllocateSharedArrayBuffer ( constructor, byteLength [ , maxByteLength ] ), https://tc39.es/ecma262/#sec-allocatesharedarraybuffer
pub fn allocate_shared_array_buffer(
    vm: &Vm,
    constructor: Gc<FunctionObject>,
    byte_length: usize,
    max_byte_length: Option<usize>,
) -> ThrowCompletionOr<Gc<ArrayBuffer>> {
    let realm = vm.current_realm().expect("AllocateSharedArrayBuffer runs in a realm");

    // 1. Let slots be « [[ArrayBufferData]] ».

    // 2. If maxByteLength is present and maxByteLength is not empty, let allocatingGrowableBuffer be true; otherwise let allocatingGrowableBuffer be false.

    // 3. If allocatingGrowableBuffer is true, then
    if let Some(max_byte_length) = max_byte_length {
        // a. If byteLength > maxByteLength, throw a RangeError exception.
        if byte_length > max_byte_length {
            return vm.throw_completion(
                ErrorKind::RangeError,
                ErrorType::ByteLengthExceedsMaxByteLength,
                &[&byte_length, &max_byte_length],
            );
        }

        // b. Append [[ArrayBufferByteLengthData]] and [[ArrayBufferMaxByteLength]] to slots.
    }

    // 4. Else,
    //        a. Append [[ArrayBufferByteLength]] to slots.

    // 5. Let obj be ? OrdinaryCreateFromConstructor(constructor, "%SharedArrayBuffer.prototype%", slots).
    let object = ordinary_create_from_constructor_of(
        vm,
        realm,
        constructor,
        Intrinsics::shared_array_buffer_prototype,
        |_, prototype| ArrayBuffer::new(vm, realm, Shared::Yes, prototype),
    )?;

    // 6. If allocatingGrowableBuffer is true, let allocLength be maxByteLength; otherwise let allocLength be byteLength.
    let alloc_length = max_byte_length.unwrap_or(byte_length);

    // 7. Let block be ? CreateSharedByteDataBlock(allocLength).
    // AD-HOC: We track [[ArrayBufferByteLength(Data)]] via the length of the Data Block, so reserve allocLength
    //         up front and expose byteLength as the current length.
    let block = create_shared_byte_data_block(vm, byte_length, Some(alloc_length))?;

    // 8. Set obj.[[ArrayBufferData]] to block.
    object.set_data_block(vm, block);

    // 9. If allocatingGrowableBuffer is true, then
    if let Some(max_byte_length) = max_byte_length {
        // a. Assert: byteLength ≤ maxByteLength.
        assert!(byte_length <= max_byte_length);

        // FIXME: b. Let byteLengthBlock be ? CreateSharedByteDataBlock(8).
        // FIXME: c. Perform SetValueInBuffer(byteLengthBlock, 0, biguint64, ℤ(byteLength), true, seq-cst).
        // FIXME: d. Set obj.[[ArrayBufferByteLengthData]] to byteLengthBlock.

        // e. Set obj.[[ArrayBufferMaxByteLength]] to maxByteLength.
        object.set_max_byte_length(vm, max_byte_length);
    }

    // 10. Else,
    //         a. Set obj.[[ArrayBufferByteLength]] to byteLength.

    // 11. Return obj.
    Ok(object)
}

// 25.1.3.2 ArrayBufferByteLength ( arrayBuffer, order ), https://tc39.es/ecma262/#sec-arraybufferbytelength
pub fn array_buffer_byte_length(array_buffer: &ArrayBuffer, _order: Order) -> usize {
    // FIXME: 1. If IsSharedArrayBuffer(arrayBuffer) is true and arrayBuffer has an [[ArrayBufferByteLengthData]] internal slot, then
    // FIXME:     a. Let bufferByteLengthBlock be arrayBuffer.[[ArrayBufferByteLengthData]].
    // FIXME:     b. Let rawLength be GetRawBytesFromSharedBlock(bufferByteLengthBlock, 0, biguint64, true, order).
    // FIXME:     c. Let isLittleEndian be the value of the [[LittleEndian]] field of the surrounding agent's Agent Record.
    // FIXME:     d. Return ℝ(RawBytesToNumeric(biguint64, rawLength, isLittleEndian)).

    // 2. Assert: IsDetachedBuffer(arrayBuffer) is false.
    assert!(!array_buffer.is_detached());

    // 3. Return arrayBuffer.[[ArrayBufferByteLength]].
    array_buffer.byte_length()
}

/// static_cast<f16>(double): the bits of the binary16 value nearest the double, ties to the even significand. A NaN
/// becomes the quiet NaN that keeps the sign and the top bits of the payload, as the hardware conversion does.
pub fn f64_to_binary16_bits(value: f64) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    if value.is_nan() {
        return sign | 0x7e00 | ((bits >> 42) & 0x1ff) as u16;
    }
    if value == 0.0 {
        return sign;
    }
    if value.is_infinite() {
        return sign | 0x7c00;
    }
    let rounded = round_to_binary16(value).abs();
    if rounded.is_infinite() {
        return sign | 0x7c00;
    }
    // The rounded value is a binary16 value, so the conversions below are exact.
    if rounded < 2f64.powi(-14) {
        return sign | (rounded * 2f64.powi(24)) as u16;
    }
    let rounded_bits = rounded.to_bits();
    let exponent = ((rounded_bits >> 52) & 0x7ff) as i32 - 1023;
    let significand = ((rounded_bits >> 42) & 0x3ff) as u16;
    sign | (((exponent + 15) as u16) << 10) | significand
}

pub fn binary16_bits_to_f64(bits: u16) -> f64 {
    let exponent = (bits >> 10) & 0x1f;
    let significand = bits & 0x3ff;
    let magnitude = match exponent {
        0 => f64::from(significand) * 2f64.powi(-24),
        0x1f if significand == 0 => f64::INFINITY,
        0x1f => f64::NAN,
        _ => {
            // NB: Rebase the exponent from binary16 to binary64 and left-align
            //     the ten fraction bits in the 52-bit binary64 fraction.
            let biased_exponent = u64::from(exponent) + 1023 - 15;
            f64::from_bits((biased_exponent << 52) | (u64::from(significand) << 42))
        }
    };
    if bits & 0x8000 == 0 { magnitude } else { -magnitude }
}

/// Write a list of numeric values to an unshared typed array. Integer
/// inputs can skip the round trip through f64 for integer destinations.
fn write_numbers<S: Copy>(
    bytes: &mut [u8],
    element_type: ElementType,
    values: &[S],
    number: impl Fn(S) -> f64,
    integer: impl Fn(S) -> i32,
) {
    use ElementType::*;

    fn write<S: Copy, T: bytemuck::Pod>(bytes: &mut [u8], values: &[S], convert: impl Fn(S) -> T) {
        for (slot, &value) in bytemuck::cast_slice_mut(bytes).iter_mut().zip(values) {
            *slot = convert(value);
        }
    }
    match element_type {
        Int8 | Uint8 => write(bytes, values, |value| integer(value) as u8),
        Uint8Clamped => write(bytes, values, |value| value_conversions::to_u8_clamp(number(value))),
        Int16 | Uint16 => write(bytes, values, |value| integer(value) as u16),
        Int32 | Uint32 => write(bytes, values, integer),
        Float16 => write(bytes, values, |value| f64_to_binary16_bits(number(value))),
        Float32 => write(bytes, values, |value| number(value) as f32),
        Float64 => write(bytes, values, number),
        BigInt64 | BigUint64 => unreachable!("BigInt elements are not Numbers"),
    }
}

/// NumericToRawBytes of the Number `number` as an element of the Number element type `element_type`, as a
/// little-endian bit string in the low Element Size bytes.
fn number_to_element_bits(element_type: ElementType, number: f64) -> u64 {
    match element_type {
        ElementType::Float16 => u64::from(f64_to_binary16_bits(number)),
        ElementType::Float32 => u64::from((number as f32).to_bits()),
        ElementType::Float64 => number.to_bits(),
        ElementType::Int32 => u64::from(value_conversions::to_i32(number) as u32),
        ElementType::Int16 => u64::from(value_conversions::to_i16(number) as u16),
        ElementType::Int8 => u64::from(value_conversions::to_i8(number) as u8),
        ElementType::Uint32 => u64::from(value_conversions::to_u32(number)),
        ElementType::Uint16 => u64::from(value_conversions::to_u16(number)),
        ElementType::Uint8 => u64::from(value_conversions::to_u8(number)),
        ElementType::Uint8Clamped => u64::from(value_conversions::to_u8_clamp(number)),
        ElementType::BigInt64 | ElementType::BigUint64 => unreachable!("BigInt elements are no Numbers"),
    }
}

/// The little-endian bits of the element of `size` bytes at `address`.
///
/// # Safety
///
/// `address` must have the element's bytes, which nothing writes concurrently.
unsafe fn read_element_bits(address: *const u8, size: usize) -> u64 {
    // SAFETY: The caller passes an address that has the element's bytes.
    unsafe {
        match size {
            1 => u64::from(address.read()),
            2 => u64::from(u16::from_le(address.cast::<u16>().read_unaligned())),
            4 => u64::from(u32::from_le(address.cast::<u32>().read_unaligned())),
            8 => u64::from_le(address.cast::<u64>().read_unaligned()),
            _ => unreachable!("elements have 1, 2, 4 or 8 bytes"),
        }
    }
}

/// Writes the low `size` bytes of `bits` little-endian to `address`.
///
/// # Safety
///
/// `address` must have room for the element's bytes, which nothing accesses concurrently.
unsafe fn write_element_bits(address: *mut u8, size: usize, bits: u64) {
    // SAFETY: The caller passes an address with room for the element's bytes.
    unsafe {
        match size {
            1 => address.write(bits as u8),
            2 => address.cast::<u16>().write_unaligned((bits as u16).to_le()),
            4 => address.cast::<u32>().write_unaligned((bits as u32).to_le()),
            8 => address.cast::<u64>().write_unaligned(bits.to_le()),
            _ => unreachable!("elements have 1, 2, 4 or 8 bytes"),
        }
    }
}

// 25.1.3.14 RawBytesToNumeric ( type, rawBytes, isLittleEndian ), https://tc39.es/ecma262/#sec-rawbytestonumeric
/// `raw_bytes` holds the raw bytes as a little-endian integer.
#[inline]
pub fn raw_bytes_to_numeric(vm: &Vm, element_type: ElementType, raw_bytes: u64, is_little_endian: bool) -> Value {
    // 1. Let elementSize be the Element Size value specified in Table 70 for Element Type type.
    //    NOTE: Used in step 7, but not needed with our implementation of that step.

    // 2. If isLittleEndian is false, reverse the order of the elements of rawBytes.
    let little_endian_value = if is_little_endian {
        raw_bytes
    } else {
        reverse_raw_bytes(element_type, raw_bytes)
    };

    match element_type {
        // 8. If IsBigIntElementType(type) is true, return the BigInt value that corresponds to intValue.
        ElementType::BigInt64 => Value::from_bigint(BigInt::create(vm, NumBigInt::from(little_endian_value as i64))),
        ElementType::BigUint64 => Value::from_bigint(BigInt::create(vm, NumBigInt::from(little_endian_value))),
        // OPTIMIZATION: The Number values of the integer elements that fit in an i32 are made as int32 values directly.
        ElementType::Uint8 | ElementType::Uint8Clamped => Value::from_i32(i32::from(little_endian_value as u8)),
        ElementType::Uint16 => Value::from_i32(i32::from(little_endian_value as u16)),
        ElementType::Int8 => Value::from_i32(i32::from(little_endian_value as u8 as i8)),
        ElementType::Int16 => Value::from_i32(i32::from(little_endian_value as u16 as i16)),
        ElementType::Int32 => Value::from_i32(little_endian_value as u32 as i32),
        ElementType::Uint32 | ElementType::Float16 | ElementType::Float32 | ElementType::Float64 => {
            Value::from_f64(number_from_element_bits(element_type, little_endian_value))
        }
    }
}

/// Steps 3 to 7 and 9 of RawBytesToNumeric, for a Number element type and the element's bytes concatenated as a
/// little-endian bit string.
#[inline]
pub(super) fn number_from_element_bits(element_type: ElementType, little_endian_value: u64) -> f64 {
    match element_type {
        // 3. If type is Float16, then
        ElementType::Float16 => {
            // a. Let value be the byte elements of rawBytes concatenated and interpreted as a little-endian bit string encoding of an IEEE 754-2019 binary16 value.
            let value = binary16_bits_to_f64(little_endian_value as u16);

            // b. If value is an IEEE 754-2019 binary16 NaN value, return the NaN Number value.
            if value.is_nan() {
                return f64::NAN;
            }

            // c. Return the Number value that corresponds to value.
            value
        }
        // 4. If type is Float32, then
        ElementType::Float32 => {
            // a. Let value be the byte elements of rawBytes concatenated and interpreted as a little-endian bit string encoding of an IEEE 754-2019 binary32 value.
            let value = f32::from_bits(little_endian_value as u32);

            // b. If value is an IEEE 754-2019 binary32 NaN value, return the NaN Number value.
            if value.is_nan() {
                return f64::NAN;
            }

            // c. Return the Number value that corresponds to value.
            f64::from(value)
        }
        // 5. If type is Float64, then
        ElementType::Float64 => {
            // a. Let value be the byte elements of rawBytes concatenated and interpreted as a little-endian bit string encoding of an IEEE 754-2019 binary64 value.
            let value = f64::from_bits(little_endian_value);

            // b. If value is an IEEE 754-2019 binary64 NaN value, return the NaN Number value.
            if value.is_nan() {
                return f64::NAN;
            }

            // c. Return the Number value that corresponds to value.
            value
        }
        // 6. If IsUnsignedElementType(type) is true, then
        //     a. Let intValue be the byte elements of rawBytes concatenated and interpreted as a bit string encoding of an unsigned little-endian binary number.
        // 7. Else,
        //     a. Let intValue be the byte elements of rawBytes concatenated and interpreted as a bit string encoding of a binary little-endian two's complement number of bit length elementSize × 8.
        //
        // 9. Otherwise, return the Number value that corresponds to intValue.
        ElementType::Uint8 | ElementType::Uint8Clamped => f64::from(little_endian_value as u8),
        ElementType::Uint16 => f64::from(little_endian_value as u16),
        ElementType::Uint32 => f64::from(little_endian_value as u32),
        ElementType::Int8 => f64::from(little_endian_value as u8 as i8),
        ElementType::Int16 => f64::from(little_endian_value as u16 as i16),
        ElementType::Int32 => f64::from(little_endian_value as u32 as i32),
        ElementType::BigInt64 | ElementType::BigUint64 => unreachable!("BigInt elements are no Numbers"),
    }
}

// 25.1.3.17 NumericToRawBytes ( type, value, isLittleEndian ), https://tc39.es/ecma262/#sec-numerictorawbytes
/// The result holds the raw bytes as a little-endian integer, in its low Element Size bytes.
pub fn numeric_to_raw_bytes(vm: &Vm, element_type: ElementType, value: Value, is_little_endian: bool) -> u64 {
    assert!(value.is_number() || value.is_bigint());
    let little_endian_bytes: u64 = match element_type {
        ElementType::BigInt64 => value.to_bigint_int64(vm).must() as u64,
        ElementType::BigUint64 => value.to_bigint_uint64(vm).must(),
        // OPTIMIZATION: ToInt8 to ToUint32 of an int32 are its low bits, and ToUint8Clamp of one is it clamped.
        ElementType::Uint8Clamped if value.is_int32() => u64::from(value.as_i32().clamp(0, 255) as u8),
        ElementType::Int8
        | ElementType::Uint8
        | ElementType::Int16
        | ElementType::Uint16
        | ElementType::Int32
        | ElementType::Uint32
            if value.is_int32() =>
        {
            u64::from(value.as_i32() as u32)
        }
        _ => number_to_element_bits(element_type, value.to_double(vm).must()),
    };
    if is_little_endian {
        little_endian_bytes
    } else {
        reverse_raw_bytes(element_type, little_endian_bytes)
    }
}

/// Reverses the order of the raw bytes of an element, which are the low Element Size bytes of `raw_bytes`.
fn reverse_raw_bytes(element_type: ElementType, raw_bytes: u64) -> u64 {
    raw_bytes.swap_bytes() >> (64 - 8 * element_type.size())
}

impl SnapshotField for ViewWindow {
    fn wire() -> Wire {
        Wire::Record(vec![
            Field::new("length", ByteLength::wire()),
            Field::new("[[ByteOffset]]", Wire::Unsigned),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        self.length().write(writer);
        self.byte_offset.get().write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self::new(ByteLength::read(loader)?, usize::read(loader)?))
    }
}
