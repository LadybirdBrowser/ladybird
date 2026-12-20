/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod vector;

pub use vector::{BoxedSlice, IntoIter, Vector};

use crate::{Element, ObjectField, Storage, runtime};
use allocator_api2::alloc::{AllocError, Allocator};
use core::alloc::Layout;
use core::marker::PhantomData;
use core::ptr::NonNull;

// Only this module can construct a typed allocator. Do not expose the
// allocator via a Deref to Vec, an iterator, or an allocator() accessor:
// an allocator for one T could then be used for an unrelated U.
struct Heap<T>(PhantomData<fn() -> T>);

impl<T> Heap<T> {
    const NEW: Self = Self(PhantomData);
}

impl<T> Clone for Heap<T> {
    fn clone(&self) -> Self {
        Self::NEW
    }
}

impl<T: Element> Heap<T> {
    unsafe fn resize(&self, pointer: NonNull<u8>, old: Layout, new: Layout) -> Result<NonNull<[u8]>, AllocError> {
        if old.size() == 0 {
            return self.allocate(new);
        }
        if new.size() == 0 {
            unsafe { self.deallocate(pointer, old) };
            return self.allocate(new);
        }
        // SAFETY: Both sizes are nonzero and the client owns the old
        // allocation. The policy cannot change between grow and shrink.
        let ptr = unsafe { runtime::resize(T::STORAGE.domain(), pointer.as_ptr(), old, new) };
        let ptr = NonNull::new(ptr).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(ptr, new.size()))
    }
}

// SAFETY: All nonempty blocks come from one process heap and their
// reported capacity is exactly the requested size. Zero-sized layouts
// use aligned dangling pointers and never enter the raw heap.
unsafe impl<T: Element> Allocator for Heap<T> {
    #[inline]
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let ptr = NonNull::new(runtime::allocate(T::STORAGE.domain(), layout)).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(ptr, layout.size()))
    }

    #[inline]
    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        // SAFETY: The caller returns a live block with its original layout.
        unsafe { runtime::free(ptr.as_ptr(), layout) };
    }

    #[inline]
    unsafe fn grow(&self, ptr: NonNull<u8>, old: Layout, new: Layout) -> Result<NonNull<[u8]>, AllocError> {
        unsafe { self.resize(ptr, old, new) }
    }

    #[inline]
    unsafe fn shrink(&self, ptr: NonNull<u8>, old: Layout, new: Layout) -> Result<NonNull<[u8]>, AllocError> {
        unsafe { self.resize(ptr, old, new) }
    }
}
