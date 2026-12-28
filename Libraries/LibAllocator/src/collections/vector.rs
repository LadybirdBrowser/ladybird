/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Element, Heap, ObjectField, Storage};
use allocator_api2::{boxed::Box, collections::TryReserveError, vec};
use core::fmt;
use core::mem::MaybeUninit;
use core::ops::{Deref, DerefMut};

/// Growable storage whose domain follows T, including on growth, cloning
/// and conversion to a boxed slice. An unknown T requires a storage audit
/// or a standard library vector in an opaque domain.
///
/// ```compile_fail
/// struct Unclassified(*const u8);
/// let values = liballocator::Vector::<Unclassified>::new();
/// ```
///
/// ```compile_fail
/// let handles = liballocator::Vector::<&u8>::new();
/// let bytes = allocator_api2::vec::Vec::<u8, _>::new_in(handles.allocator());
/// ```
///
/// ```compile_fail
/// let handles = liballocator::Vector::<&u8>::new();
/// let _ = handles.into_iter().allocator();
/// ```
#[repr(transparent)]
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Vector<T: Element>(vec::Vec<T, Heap<T>>);

/// Owned, fixed-length storage with the same classification as `Vector<T>`.
#[repr(transparent)]
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BoxedSlice<T: Element>(Box<[T], Heap<T>>);

impl<T: Element> Vector<T> {
    pub const fn new() -> Self {
        Self(vec::Vec::new_in(Heap::NEW))
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self(vec::Vec::with_capacity_in(capacity, Heap::NEW))
    }

    pub fn capacity(&self) -> usize {
        self.0.capacity()
    }

    pub fn reserve(&mut self, additional: usize) {
        self.0.reserve(additional);
    }

    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.0.try_reserve(additional)
    }

    /// Reserve space for a known number of elements without speculative growth.
    pub fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.0.try_reserve_exact(additional)
    }

    pub fn shrink_to_fit(&mut self) {
        self.0.shrink_to_fit();
    }

    pub fn as_slice(&self) -> &[T] {
        self.0.as_slice()
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        self.0.as_mut_slice()
    }

    pub fn as_ptr(&self) -> *const T {
        self.0.as_ptr()
    }

    pub fn as_mut_ptr(&mut self) -> *mut T {
        self.0.as_mut_ptr()
    }

    /// Expose the unused part of the allocation for direct writes before `set_len`.
    pub fn spare_capacity_mut(&mut self) -> &mut [MaybeUninit<T>] {
        self.0.spare_capacity_mut()
    }

    /// Update the length after writing directly into the reserved storage.
    ///
    /// # Safety
    /// The new length must fit within the capacity. Every newly exposed
    /// element must already hold a valid, initialized value of T.
    pub unsafe fn set_len(&mut self, length: usize) {
        // SAFETY: The caller guarantees both conditions required by Vec::set_len.
        unsafe { self.0.set_len(length) };
    }

    pub fn push(&mut self, value: T) {
        self.0.push(value);
    }

    pub fn pop(&mut self) -> Option<T> {
        self.0.pop()
    }

    pub fn insert(&mut self, index: usize, value: T) {
        self.0.insert(index, value);
    }

    /// Insert a sequence without staging elements in the global allocator.
    pub fn insert_many(&mut self, index: usize, values: impl IntoIterator<Item = T>) {
        let length = self.len();
        assert!(index <= length);
        self.extend(values);
        self[index..].rotate_left(length - index);
    }

    pub fn remove(&mut self, index: usize) -> T {
        self.0.remove(index)
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn truncate(&mut self, length: usize) {
        self.0.truncate(length);
    }

    pub fn resize(&mut self, length: usize, value: T)
    where
        T: Clone,
    {
        self.0.resize(length, value);
    }

    #[inline]
    pub fn extend_from_slice(&mut self, slice: &[T])
    where
        T: Copy,
    {
        self.0.reserve(slice.len());
        // SAFETY: The vector has room for the slice after its elements, and the slice, which can't be the vector's own
        //         while this borrows it, is copied there before it counts.
        unsafe {
            core::ptr::copy_nonoverlapping(slice.as_ptr(), self.0.as_mut_ptr().add(self.0.len()), slice.len());
            self.0.set_len(self.0.len() + slice.len());
        }
    }

    pub fn into_boxed_slice(self) -> BoxedSlice<T> {
        BoxedSlice(self.0.into_boxed_slice())
    }
}

impl<T: Element> BoxedSlice<T> {
    pub fn into_vec(self) -> Vector<T> {
        Vector(self.0.into_vec())
    }
}

impl<T: Element> Extend<T> for Vector<T> {
    // OPTIMIZATION: allocator_api2 checks the capacity and stores the length for each element. Here the elements that the
    //               iterator promises go into reserved slots in a plain loop, which compiles to a copy for slices.
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        let mut iter = iter.into_iter();
        let (promised, _) = iter.size_hint();
        self.0.reserve(promised);
        let mut written = 0;
        // NB: The slots come first, so that the last step of the loop takes no element without a slot for it.
        for (slot, value) in self.0.spare_capacity_mut()[..promised].iter_mut().zip(iter.by_ref()) {
            slot.write(value);
            written += 1;
        }
        // SAFETY: The loop initialized the first `written` slots after the elements.
        unsafe { self.0.set_len(self.0.len() + written) };
        self.0.extend(iter);
    }
}

impl<T: Element> FromIterator<T> for Vector<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let iter = iter.into_iter();
        let mut result = Self::with_capacity(iter.size_hint().0);
        result.extend(iter);
        result
    }
}

impl<T: Element> FromIterator<T> for BoxedSlice<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Vector::from_iter(iter).into_boxed_slice()
    }
}

impl<T: Element> Default for Vector<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Element> Default for BoxedSlice<T> {
    fn default() -> Self {
        Vector::new().into_boxed_slice()
    }
}

impl<T: Element + Clone> From<&[T]> for Vector<T> {
    fn from(slice: &[T]) -> Self {
        slice.iter().cloned().collect()
    }
}

impl<T: Element + Clone> From<&[T]> for BoxedSlice<T> {
    fn from(slice: &[T]) -> Self {
        Vector::from(slice).into_boxed_slice()
    }
}

macro_rules! slice_traits {
    ($owner:ident) => {
        // SAFETY: The owner holds a pointer and its length/capacity.
        // Elements live in a separate allocation classified by T.
        unsafe impl<T: Element> ObjectField for $owner<T> {}
        unsafe impl<T: Element> Element for $owner<T> {
            const STORAGE: Storage = Storage::Pointers;
        }

        impl<T: Element> Deref for $owner<T> {
            type Target = [T];

            fn deref(&self) -> &[T] {
                &self.0
            }
        }

        impl<T: Element> DerefMut for $owner<T> {
            fn deref_mut(&mut self) -> &mut [T] {
                &mut self.0
            }
        }

        impl<T: Element> AsRef<[T]> for $owner<T> {
            fn as_ref(&self) -> &[T] {
                self
            }
        }

        impl<T: Element + fmt::Debug> fmt::Debug for $owner<T> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl<T: Element, const N: usize> From<[T; N]> for $owner<T> {
            fn from(array: [T; N]) -> Self {
                array.into_iter().collect()
            }
        }

        impl<'a, T: Element> IntoIterator for &'a $owner<T> {
            type Item = &'a T;
            type IntoIter = core::slice::Iter<'a, T>;

            fn into_iter(self) -> Self::IntoIter {
                self.iter()
            }
        }

        impl<'a, T: Element> IntoIterator for &'a mut $owner<T> {
            type Item = &'a mut T;
            type IntoIter = core::slice::IterMut<'a, T>;

            fn into_iter(self) -> Self::IntoIter {
                self.iter_mut()
            }
        }
    };
}

slice_traits!(Vector);
slice_traits!(BoxedSlice);

pub struct IntoIter<T: Element>(vec::IntoIter<T, Heap<T>>);

impl<T: Element> IntoIterator for Vector<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        IntoIter(self.0.into_iter())
    }
}

impl<T: Element> IntoIterator for BoxedSlice<T> {
    type Item = T;
    type IntoIter = IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.into_vec().into_iter()
    }
}

impl<T: Element> Iterator for IntoIter<T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.0.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T: Element> DoubleEndedIterator for IntoIter<T> {
    fn next_back(&mut self) -> Option<T> {
        self.0.next_back()
    }
}

impl<T: Element> ExactSizeIterator for IntoIter<T> {}
impl<T: Element> core::iter::FusedIterator for IntoIter<T> {}
