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
//! The object that owns the storage visits the values it uses and the ValueStorage cell, which visits nothing itself.
//! A cell is owned by one object at a time, and is collected once its object drops it. Storage allocation never
//! collects garbage, so an object may grow its storage in the middle of a change (a new shape set
//! before its storage grows), and callers may hold on to anything across the growth.

use crate::gc::class::{GcCell, define_cell};
use crate::gc::heap::{Heap, SizeClassAllocator};
use crate::gc::visitor::{Trace, Visitor};
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::INDEXED_ELEMENTS_HEADER_SIZE;
use crate::layout::value::Value;

#[repr(C)]
pub struct ValueStorage {
    header: CellHeader,
    _padding: [u8; 1],
    capacity: u32,
    values: [Value; 0],
}

define_cell!(ValueStorage, Other);

// SAFETY: The object that owns the storage visits the values it uses.
unsafe impl Trace for ValueStorage {
    fn trace(&self, _: &mut Visitor) {}
}

/// Where the values start in a ValueStorage cell.
pub const VALUES_OFFSET: usize = core::mem::offset_of!(ValueStorage, values);

const _: () = {
    assert!(INDEXED_ELEMENTS_HEADER_SIZE == size_of::<u32>());
    assert!(core::mem::offset_of!(ValueStorage, capacity) == VALUES_OFFSET - INDEXED_ELEMENTS_HEADER_SIZE);
    assert!(VALUES_OFFSET == size_of::<ValueStorage>());
    assert!(VALUES_OFFSET == 16);
};

/// Larger storage is a large cell.
pub const MAX_CELL_CAPACITY: u32 = 1024;

/// The capacities of the size classes of ValueStorage cells, ending in MAX_CELL_CAPACITY.
pub const SIZE_CLASS_CAPACITIES: [u32; 20] = [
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
    512,
    768,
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

/// Where a ValueStorage cell keeps its capacity.
pub const CAPACITY_OFFSET: usize = core::mem::offset_of!(ValueStorage, capacity);

/// The bytes every ValueStorage cell starts with, up to its values, as u64 words, with a capacity of zero, for JIT code
/// that allocates storage itself.
pub fn cell_header_template() -> [u64; VALUES_OFFSET / 8] {
    let storage = ValueStorage {
        header: CellHeader::for_class(ValueStorage::CLASS),
        _padding: [0; 1],
        capacity: 0,
        values: [],
    };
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
pub fn size_classes(heap: &Heap) -> &[SizeClassAllocator] {
    heap.size_classes(ValueStorage::CLASS, &SIZE_CLASS_CELL_SIZES)
}

/// Allocates storage for at least `capacity` values (rounded up to its size class), all set to `fill`, and returns the
/// first value. Never collects garbage.
pub fn allocate(heap: &Heap, capacity: u32, fill: Value) -> *mut Value {
    let Some(&index) = SIZE_CLASS_INDICES.get(capacity as usize) else {
        return allocate_large(heap, capacity, fill);
    };
    let index = usize::from(index);
    let storage = heap.allocate_storage_with_size_class(
        size_classes(heap)[index],
        |_| ValueStorage {
            header: CellHeader::for_class(ValueStorage::CLASS),
            _padding: [0; 1],
            capacity: SIZE_CLASS_CAPACITIES[index],
            values: [],
        },
        fill,
    );
    // NB: The values follow the cell's header.
    storage
        .as_ptr()
        .cast::<u8>()
        .wrapping_add(VALUES_OFFSET)
        .cast::<Value>()
}

/// Allocates a large cell for `capacity` values.
///
/// NB: The cell takes whole blocks, but its capacity stays the one asked for: objects store past their elements without
///     checking that they stay dense as long as the storage has room, so more room would change what stays dense.
#[cold]
fn allocate_large(heap: &Heap, capacity: u32, fill: Value) -> *mut Value {
    let size = libgc_api::capi::gc_large_cell_capacity(VALUES_OFFSET + capacity as usize * size_of::<Value>());
    let storage = heap.allocate_large_storage(
        size,
        |_| ValueStorage {
            header: CellHeader::for_class(ValueStorage::CLASS),
            _padding: [0; 1],
            capacity,
            values: [],
        },
        fill,
    );
    // NB: The values follow the cell's header.
    storage
        .as_ptr()
        .cast::<u8>()
        .wrapping_add(VALUES_OFFSET)
        .cast::<Value>()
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
