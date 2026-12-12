/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The growable buffer that the lists of the DOM which C++ reads keep their entries in.

use core::cell::Cell;
use std::alloc::Layout;

/// Values of `T` in a buffer that Rust allocates, as many as the size, with room for the capacity, laid out as C++ reads
/// the lists that embed it: the pointer to the buffer, the size and the capacity. The buffer is null where the capacity
/// is 0. The values are never dropped, so `T` holds nothing that needs to be.
#[repr(C)]
pub struct RawBuffer<T> {
    items: Cell<*mut T>,
    size: Cell<u32>,
    capacity: Cell<u32>,
}

const _: () = assert!(size_of::<RawBuffer<u32>>() == 16 && align_of::<RawBuffer<u32>>() == 8);
const _: () = assert!(core::mem::offset_of!(RawBuffer<u32>, items) == 0);
const _: () = assert!(core::mem::offset_of!(RawBuffer<u32>, size) == 8);
const _: () = assert!(core::mem::offset_of!(RawBuffer<u32>, capacity) == 12);

impl<T> RawBuffer<T> {
    /// A buffer that holds no values, and no allocation.
    #[inline(always)]
    pub(super) const fn new() -> Self {
        Self {
            items: Cell::new(core::ptr::null_mut()),
            size: Cell::new(0),
            capacity: Cell::new(0),
        }
    }

    #[inline(always)]
    pub(super) fn len(&self) -> usize {
        self.size.get() as usize
    }

    #[inline(always)]
    pub(super) fn capacity(&self) -> usize {
        self.capacity.get() as usize
    }

    /// The start of the buffer, which is null where it has no allocation.
    #[inline(always)]
    pub(super) fn as_ptr(&self) -> *mut T {
        self.items.get()
    }

    /// The values the buffer holds.
    ///
    /// # Safety
    ///
    /// Nothing may grow or free the buffer while the slice is borrowed.
    #[inline(always)]
    pub(super) unsafe fn as_slice(&self) -> &[T] {
        // SAFETY: The buffer holds `size` values, or is null where it never had any.
        unsafe { ak::slice_from_raw_parts(self.items.get(), self.len()) }
    }

    /// Sets the number of values the buffer holds.
    ///
    /// # Safety
    ///
    /// `size` must be at most the capacity, and the first `size` values must be written.
    #[inline(always)]
    pub(super) unsafe fn set_len(&self, size: usize) {
        debug_assert!(size <= self.capacity());
        self.size.set(size as u32);
    }

    /// Empties the buffer, which keeps its allocation.
    #[inline(always)]
    pub(super) fn clear(&self) {
        self.size.set(0);
    }

    /// Makes room for at least `needed` values, growing the buffer to twice its capacity, and to at least
    /// `minimum_capacity`, where it has less room.
    #[inline(always)]
    pub(super) fn reserve(&self, needed: usize, minimum_capacity: usize) {
        if needed > self.capacity() {
            self.grow(needed, minimum_capacity);
        }
    }

    #[cold]
    fn grow(&self, needed: usize, minimum_capacity: usize) {
        let capacity = self.capacity();
        let new_capacity = needed.max(capacity * 2).max(minimum_capacity);
        let new_capacity_u32 = u32::try_from(new_capacity).expect("a DOM list is never that long");
        // SAFETY: The buffer was allocated with the layout of `capacity` values, or is null where `capacity` is 0, and
        //         `new_capacity` is greater.
        self.items
            .set(unsafe { reallocate(self.items.get(), capacity, new_capacity) });
        self.capacity.set(new_capacity_u32);
    }

    /// Frees the buffer, which leaves it empty.
    pub(super) fn free(&self) {
        let capacity = self.capacity();
        if capacity != 0 {
            // SAFETY: The buffer was allocated with the layout of `capacity` values.
            unsafe { std::alloc::dealloc(self.items.get().cast(), Layout::array::<T>(capacity).unwrap()) };
        }
        self.items.set(core::ptr::null_mut());
        self.size.set(0);
        self.capacity.set(0);
    }
}

/// Moves `old_count` values of `T` at `buffer`, allocated for that many, or null where it is 0, to a new buffer for
/// `new_count`.
///
/// # Safety
///
/// `buffer` must have been allocated by the global allocator with the layout of `old_count` values of `T`, or be null
/// where `old_count` is 0, and `new_count` must be greater than `old_count`.
pub(super) unsafe fn reallocate<T>(buffer: *mut T, old_count: usize, new_count: usize) -> *mut T {
    let new_layout = Layout::array::<T>(new_count).expect("a DOM list fits in memory");
    // SAFETY: Guaranteed by the caller.
    let new_buffer = unsafe {
        match old_count {
            0 => std::alloc::alloc(new_layout),
            _ => std::alloc::realloc(buffer.cast(), Layout::array::<T>(old_count).unwrap(), new_layout.size()),
        }
    };
    if new_buffer.is_null() {
        std::alloc::handle_alloc_error(new_layout);
    }
    new_buffer.cast()
}
