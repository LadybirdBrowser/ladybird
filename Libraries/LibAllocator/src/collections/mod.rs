/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod inline_vector;
mod object;
mod vector;

pub use inline_vector::InlineVector;
pub use object::{BoxedValue, NativeBox};
pub use vector::{BoxedSlice, IntoIter, Vector};

use crate::{Domain, Element, NativeObject, ObjectField, Storage, runtime};
use allocator_api2::alloc::{AllocError, Allocator};
use core::alloc::Layout;
use core::marker::PhantomData;
use core::ptr::NonNull;

// These markers can only be named within the private collections module.
// Each role specifies which types are eligible and how to classify them.
pub enum Object {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {}

pub trait Role<T> {
    const DOMAIN: Domain;
}

impl<T: NativeObject> Role<T> for Object {
    const DOMAIN: Domain = Domain::Object;
}

impl<T: Element> Role<T> for Value {
    const DOMAIN: Domain = T::STORAGE.domain();
}

// Only this module can construct a typed allocator. Do not expose the
// allocator via a Deref to Vec, an iterator, or an allocator() accessor:
// an allocator for one T could then be used for an unrelated U.
struct Heap<T, R = Value>(PhantomData<fn() -> (T, R)>);

impl<T, R> Heap<T, R> {
    const NEW: Self = Self(PhantomData);
}

impl<T, R> Clone for Heap<T, R> {
    fn clone(&self) -> Self {
        Self::NEW
    }
}

impl<T, R: Role<T>> Heap<T, R> {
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
        let ptr = unsafe { runtime::resize(R::DOMAIN, pointer.as_ptr(), old, new) };
        let ptr = NonNull::new(ptr).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(ptr, new.size()))
    }
}

// SAFETY: All nonempty blocks come from one process heap and their
// reported capacity is exactly the requested size. Zero-sized layouts
// use aligned dangling pointers and never enter the raw heap.
unsafe impl<T, R: Role<T>> Allocator for Heap<T, R> {
    #[inline]
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let ptr = NonNull::new(runtime::allocate(R::DOMAIN, layout)).ok_or(AllocError)?;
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
