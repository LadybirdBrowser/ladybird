/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values of an object's named properties beyond its inline slots, or of its indexed elements.
//!
//! Objects point at the first value in a ValueStorage cell. The runtime, interpreter and JIT read the capacity
//! from the u32 immediately before that value, in the space left after the GC header. Storage
//! beyond the largest size class is a large cell (see gc_allocator_set_large()), with blocks of its own.
//!
//! The owner visits the values it uses and the ValueStorage cell. A shared buffer visits its own values
//! once, independent of how many objects point into it. An object can return large, unshared storage
//! to the heap as soon as it replaces it. Smaller cells share a block
//! and are collected normally. Storage allocation never collects garbage, so an object may grow its storage in the middle
//! of a change (a new shape set before its storage grows).

use core::cell::Cell;

use libgc_api::layout::CARD_SHIFT;

use crate::build_configuration::HEAP_REGION_OFFSET_MASK;
use crate::gc::class::{BLOCK_SIZE, GcCell, define_cell};
use crate::gc::heap::{Heap, SizeClassAllocator};
use crate::gc::visitor::{EdgeStores, Trace, Visitor};
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::member::ValueStorageSlot;
use crate::layout::object::INDEXED_ELEMENTS_HEADER_SIZE;
use crate::layout::value::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Ownership {
    Private,
    Shared,
    /// At least one array using the shared buffer needed a private copy.
    #[cfg(feature = "jit")]
    SharedAndCopied,
}

#[repr(C)]
pub struct ValueStorage {
    header: CellHeader,
    ownership: Cell<Ownership>,
    capacity: u32,
    values: [Value; 0],
}

define_cell!(ValueStorage, Other);

// SAFETY: Visit all values when shared. Otherwise the owner visits the values it uses.
unsafe impl Trace for ValueStorage {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if self.ownership.get() != Ownership::Private {
            visitor.visit_values(self.shared_values());
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: store() and remember_range() record what goes into the values, and the collector reads the dirty parts itself.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl ValueStorage {
    fn new(capacity: u32, ownership: Ownership) -> Self {
        Self {
            header: CellHeader::for_class(Self::CLASS),
            ownership: Cell::new(ownership),
            capacity,
            values: [],
        }
    }

    #[inline(always)]
    fn allocate(mut self, heap: &Heap, values: &[Value], fill: Value) -> Gc<Self> {
        assert!(values.len() <= self.capacity as usize);
        let Some(&index) = SIZE_CLASS_INDICES.get(self.capacity as usize) else {
            return self.allocate_large(heap, values, fill);
        };
        let index = usize::from(index);
        // A private buffer can use the spare slots. The capacity of a
        // shared buffer is also the length of its immutable slice.
        if self.ownership.get() == Ownership::Private {
            self.capacity = SIZE_CLASS_CAPACITIES[index];
        }
        heap.allocate_storage_with_size_class(size_classes(heap)[index], self, values, fill)
    }

    /// Keep the requested capacity for large cells. Rounding up to whole
    /// blocks would change when an object switches to sparse storage.
    #[cold]
    fn allocate_large(self, heap: &Heap, values: &[Value], fill: Value) -> Gc<Self> {
        assert!(self.capacity <= MAX_CAPACITY);
        let size = libgc_api::capi::gc_large_cell_capacity(VALUES_OFFSET + self.capacity as usize * size_of::<Value>());
        let storage = heap.allocate_large_storage(size, self, fill);
        // SAFETY: These are the newly allocated slots after the header.
        // The caller checked that the initial values fit.
        unsafe { core::ptr::copy_nonoverlapping(values.as_ptr(), storage.as_ptr().add(1).cast(), values.len()) };
        storage
    }

    #[cfg(feature = "jit")]
    pub(super) fn note_copy(&self) {
        debug_assert!(self.ownership.get() != Ownership::Private);
        self.ownership.set(Ownership::SharedAndCopied);
    }

    #[cfg(feature = "jit")]
    pub(crate) fn has_been_copied(&self) -> bool {
        self.ownership.get() == Ownership::SharedAndCopied
    }

    fn shared_values(&self) -> &[Value] {
        debug_assert!(self.ownership.get() != Ownership::Private);
        // SAFETY: The shared cell holds exactly capacity initialized values after its header.
        unsafe { ak::slice_from_raw_parts(self.values.as_ptr(), self.capacity as usize) }
    }
}

/// Packed immutable elements. Arrays can use them directly until the first write.
#[derive(Clone, Copy, Default)]
pub(crate) struct SharedValues(Option<Gc<ValueStorage>>);

impl SharedValues {
    pub(super) fn new(heap: &Heap, values: &[Value]) -> Self {
        if values.is_empty() {
            return Self(None);
        }
        debug_assert!(!values.contains(&Value::EMPTY));
        let count = u32::try_from(values.len()).expect("an array-like size fits in u32");
        Self(Some(ValueStorage::new(count, Ownership::Shared).allocate(
            heap,
            values,
            Value::EMPTY,
        )))
    }

    #[cfg(feature = "jit")]
    pub(crate) fn storage(&self) -> Option<Gc<ValueStorage>> {
        self.0
    }

    /// The caller must not allow a collection while using this slice.
    pub(crate) fn values(&self) -> &[Value] {
        self.0.as_ref().map_or(&[], |storage| storage.shared_values())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    #[cfg(feature = "jit")]
    pub(super) fn len(&self) -> usize {
        self.0.map_or(0, |storage| storage.capacity as usize)
    }
}

// SAFETY: This slot belongs to a shape's rare data, which traces it once.
unsafe impl Trace for SharedValues {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: The slot is owned by the shape, outside of the heap.
        unsafe { visitor.visit_owned_option(&self.0) };
    }
}

/// Where the values start in a ValueStorage cell.
pub const VALUES_OFFSET: usize = core::mem::offset_of!(ValueStorage, values);

const _: () = {
    assert!(INDEXED_ELEMENTS_HEADER_SIZE == size_of::<u32>());
    assert!(core::mem::offset_of!(ValueStorage, capacity) == VALUES_OFFSET - INDEXED_ELEMENTS_HEADER_SIZE);
    assert!(VALUES_OFFSET == size_of::<ValueStorage>());
    assert!(VALUES_OFFSET == 16);
};

/// A block holds only three 512-value cells or one 1024-value cell once the headers are included.
/// Add classes just below those capacities that fit four and two cells respectively. Allow for the
/// alignment of the block header on all targets, see HeapBlock::cells_offset().
const fn capacity_for_cells_per_block(cells: usize) -> u32 {
    const BLOCK_HEADER: usize = 128;
    let cell_size = (BLOCK_SIZE - BLOCK_HEADER) / cells;
    ((cell_size - VALUES_OFFSET) / size_of::<Value>()) as u32
}

/// Larger storage is a large cell.
pub const MAX_CELL_CAPACITY: u32 = 1024;

/// The capacities of the size classes of ValueStorage cells, ending in MAX_CELL_CAPACITY.
pub const SIZE_CLASS_CAPACITIES: [u32; 22] = [
    1,
    2,
    3,
    4,
    6,
    8,
    12,
    16,
    24,
    32,
    48,
    64,
    96,
    128,
    192,
    256,
    384,
    capacity_for_cells_per_block(4),
    512,
    768,
    capacity_for_cells_per_block(2),
    MAX_CELL_CAPACITY,
];

const SIZE_CLASS_CELL_SIZES: [u32; SIZE_CLASS_CAPACITIES.len()] = {
    let mut cell_sizes = [0; SIZE_CLASS_CAPACITIES.len()];
    let mut index = 0;
    while index < SIZE_CLASS_CAPACITIES.len() {
        cell_sizes[index] = (VALUES_OFFSET + SIZE_CLASS_CAPACITIES[index] as usize * size_of::<Value>()) as u32;
        index += 1;
    }
    cell_sizes
};

/// The first size class with room for each capacity up to MAX_CELL_CAPACITY.
const SIZE_CLASS_INDICES: [u8; MAX_CELL_CAPACITY as usize + 1] = {
    assert!(SIZE_CLASS_CAPACITIES.len() <= u8::MAX as usize + 1);
    let mut indices = [0; MAX_CELL_CAPACITY as usize + 1];
    let mut capacity = 0;
    let mut index = 0;
    while index < SIZE_CLASS_CAPACITIES.len() {
        while capacity <= SIZE_CLASS_CAPACITIES[index] as usize {
            indices[capacity] = index as u8;
            capacity += 1;
        }
        index += 1;
    }
    assert!(capacity == indices.len());
    indices
};

/// Compiled code reads the capacity of any storage as an int32.
pub const MAX_CAPACITY: u32 = i32::MAX as u32;

/// Where a ValueStorage cell keeps its capacity.
pub const CAPACITY_OFFSET: usize = core::mem::offset_of!(ValueStorage, capacity);

/// The bytes every ValueStorage cell starts with, up to its values, as u64 words, with a capacity of zero, for JIT code
/// that allocates storage itself.
pub fn cell_header_template() -> [u64; VALUES_OFFSET / 8] {
    let storage = ValueStorage::new(0, Ownership::Private);
    let mut words = [0; VALUES_OFFSET / 8];
    // SAFETY: The cell is VALUES_OFFSET bytes of fields without padding, which the words have room for.
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::from_ref(&storage).cast::<u8>(),
            words.as_mut_ptr().cast::<u8>(),
            VALUES_OFFSET,
        );
    }
    words
}

/// The size classes of ValueStorage cells in `heap`, in the order of SIZE_CLASS_CAPACITIES, for JIT code that
/// allocates storage itself.
pub fn size_classes(heap: &Heap) -> &[SizeClassAllocator<ValueStorage>] {
    heap.size_classes(&SIZE_CLASS_CELL_SIZES)
}

/// Allocates storage for at least `capacity` values (rounded up to its size class), all set to `fill`, and returns the
/// first value. Never collects garbage.
pub fn allocate(heap: &Heap, capacity: u32, fill: Value) -> *mut Value {
    allocate_with_values(heap, capacity, &[], fill)
}

/// Like allocate(), with the initial values copied into the storage as it is made.
#[inline(always)]
pub fn allocate_with_values(heap: &Heap, capacity: u32, values: &[Value], fill: Value) -> *mut Value {
    let storage = ValueStorage::new(capacity, Ownership::Private).allocate(heap, values, fill);
    // The values immediately follow the fixed-size header.
    storage.as_ptr().wrapping_add(1).cast()
}

/// Tries to resize a large storage cell without copying it. Shrinking can return whole blocks,
/// and growing only needs the extra blocks instead of space for both the old and new storage.
///
/// # Safety
///
/// `values` must point to the first value in a large storage cell owned exclusively by the caller.
/// `fill` must not hold a cell.
pub unsafe fn try_resize(heap: &Heap, values: *mut Value, new_capacity: u32, fill: Value) -> bool {
    assert!(!fill.is_cell());
    assert!((MAX_CELL_CAPACITY + 1..=MAX_CAPACITY).contains(&new_capacity));
    // SAFETY: The caller owns the storage.
    let old_capacity = unsafe { capacity(values) };
    assert!(old_capacity > MAX_CELL_CAPACITY);
    let size = libgc_api::capi::gc_large_cell_capacity(VALUES_OFFSET + new_capacity as usize * size_of::<Value>());
    // SAFETY: The cell is a large ValueStorage of this heap. No other user can see it before initialization.
    let storage = unsafe { cell(values) };
    // SAFETY: As above. Nothing below accesses a released block.
    if !unsafe { heap.try_resize_large_storage(storage, size) } {
        return false;
    }
    // NB: For cells too large to record their exact size, a dirty card can still cover the rest of
    //     the last block. Clear those slots when shrinking too.
    let end = (size - VALUES_OFFSET) / size_of::<Value>();
    for index in old_capacity.min(new_capacity) as usize..end {
        // SAFETY: The resized cell contains exactly this many values.
        unsafe { values.add(index).write(fill) };
    }
    // SAFETY: The caller has exclusive access to the storage.
    unsafe { (*storage.as_ptr()).capacity = new_capacity };
    true
}

/// Returns the blocks of outgrown storage without waiting for another allocation to trigger a
/// collection. Smaller cells share a block and are collected normally.
///
/// # Safety
///
/// `values` must be null or point to the first value in a storage cell that nothing uses any more.
#[inline]
pub unsafe fn release(heap: &Heap, values: *mut Value) {
    // SAFETY: The caller has relinquished the storage. The capacity determines if it has blocks of its own.
    if !values.is_null() && unsafe { capacity(values) } > MAX_CELL_CAPACITY {
        // SAFETY: The cell is a large ValueStorage of this heap, and no pointers into it remain.
        assert!(unsafe { heap.try_resize_large_storage(cell(values), 0) });
    }
}

/// Installs a new storage cell in a field of an object or environment. Even an object still being initialized
/// may have survived a collection at the end of its allocation.
#[inline(always)]
pub fn install(field: &Cell<*mut Value>, values: *mut Value) {
    // SAFETY: The field belongs to a cell of this thread.
    unsafe { libgc_api::member::remember(field) };
    field.set(values);
}

/// Writes one value into a cell, including inline properties and bindings. The card of the slot is enough
/// whether it belongs to the owner or to a separate ValueStorage cell.
///
/// # Safety
///
/// `slot` must be a writable value slot in a live cell of this thread.
#[inline(always)]
pub unsafe fn store(slot: *mut Value, value: Value) {
    // SAFETY: The caller has a writable slot in a cell.
    unsafe {
        slot.write(value);
        if value.is_cell() {
            libgc_api::member::remember(slot);
        }
    }
}

/// Dirties the cards of a range of slots after a bulk copy or a move between cards.
///
/// # Safety
///
/// The `count` values starting at `slots` must be in a live cell of this thread.
#[inline]
pub unsafe fn remember_range(slots: *const Value, count: usize) {
    if count == 0 {
        return;
    }
    let offset = slots.addr() & HEAP_REGION_OFFSET_MASK as usize;
    let first = offset >> CARD_SHIFT;
    let last = (offset + count * size_of::<Value>() - 1) >> CARD_SHIFT;
    // SAFETY: Only this thread touches the cards of the cell, and all the slots are within it.
    unsafe {
        let cards = libgc_api::capi::gc_card_table.add(first);
        // OPTIMIZATION: Most ranges are the values of a small object or array on one card, which need no call to memset.
        cards.write(1);
        if last != first {
            cards.add(1).write_bytes(1, last - first);
        }
    };
}

/// The number of values the storage has room for.
///
/// # Safety
///
/// `values` must be live storage that allocate() returned.
pub unsafe fn capacity(values: *const Value) -> u32 {
    // SAFETY: allocate() put the capacity in front of the first value.
    unsafe {
        values
            .cast::<u8>()
            .sub(INDEXED_ELEMENTS_HEADER_SIZE)
            .cast::<u32>()
            .read()
    }
}

/// The cell holding the values.
///
/// # Safety
///
/// `values` must be live storage that allocate() returned.
pub unsafe fn cell(values: *mut Value) -> Gc<ValueStorage> {
    // SAFETY: The storage starts VALUES_OFFSET bytes in front of the values.
    unsafe { Gc::from_non_null(core::ptr::NonNull::new_unchecked(values.cast::<u8>().sub(VALUES_OFFSET)).cast()) }
}

impl ValueStorageSlot {
    /// Replaces the storage with a new one of at least `capacity` values, all set to `fill`, and returns the first.
    /// Never collects garbage.
    pub fn allocate(&self, heap: &Heap, capacity: u32, fill: Value) -> *mut Value {
        let values = allocate(heap, capacity, fill);
        // SAFETY: The storage is new, and allocate() initialized every value.
        unsafe { self.set(values) };
        values
    }
}

// SAFETY: Visits the storage, the only cell the slot reaches itself, and every value in it.
unsafe impl Trace for ValueStorageSlot {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let values = self.get();
        if values.is_null() {
            return;
        }
        // SAFETY: set() only takes storage whose values are all initialized, and nothing writes them while they are
        //         visited.
        visitor.visit_values(unsafe { ak::slice_from_raw_parts(values, capacity(values) as usize) });
        // SAFETY: set() only takes storage that allocate() returned.
        let storage = unsafe { cell(values) };
        // SAFETY: The visitor only rewrites the pointer when it moves the storage.
        visitor.visit_interior_pointer(unsafe { self.as_cell() }, storage);
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: set() records the storage. The collector reads the dirty parts of the storage itself.
        unsafe { EdgeStores::assume_recorded() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_capacity_uses_the_smallest_size_class_that_fits() {
        for capacity in 0..=MAX_CELL_CAPACITY {
            let index = usize::from(SIZE_CLASS_INDICES[capacity as usize]);
            assert!(SIZE_CLASS_CAPACITIES[index] >= capacity);
            assert!(index == 0 || SIZE_CLASS_CAPACITIES[index - 1] < capacity);
        }
    }
}
