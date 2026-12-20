/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Element, Storage, Vector};
use arrayvec::ArrayVec;
use core::ops::{Deref, DerefMut};

/// Store up to N values inline. A longer sequence moves to a typed vector
/// and keeps that allocation even if the sequence shrinks again.
///
/// A native object must not contain a buffer that can hold bytes inline.
///
/// ```compile_fail,E0277
/// use liballocator::{InlineVector, ObjectField};
/// #[derive(ObjectField)]
/// struct Request { body: InlineVector<u8, 64> }
/// ```
#[derive(Clone)]
pub struct InlineVector<T: Element, const N: usize>(Repr<T, N>);

#[derive(Clone)]
enum Repr<T: Element, const N: usize> {
    Inline(ArrayVec<T, N>),
    Heap(Vector<T>),
}

// SAFETY: The owner can contain both inline elements and a vector handle
// over its lifetime. In particular, InlineVector<u8, N> is a mixed record.
unsafe impl<T: Element, const N: usize> Element for InlineVector<T, N> {
    const STORAGE: Storage = T::STORAGE.combine(Storage::Pointers);
}

impl<T: Element, const N: usize> InlineVector<T, N> {
    pub const fn new() -> Self {
        Self(Repr::Inline(ArrayVec::new_const()))
    }

    fn spill_if_needed(&mut self, length: usize) {
        if let Repr::Inline(items) = &mut self.0
            && length > N
        {
            let mut heap = Vector::with_capacity(length);
            heap.extend(items.take());
            self.0 = Repr::Heap(heap);
        }
    }

    pub fn push(&mut self, value: T) {
        if let Repr::Inline(items) = &self.0 {
            self.spill_if_needed(items.len().checked_add(1).expect("capacity overflow"));
        }
        match &mut self.0 {
            Repr::Inline(items) => items.push(value),
            Repr::Heap(items) => items.push(value),
        }
    }

    pub fn resize(&mut self, length: usize, value: T)
    where
        T: Clone,
    {
        self.spill_if_needed(length);
        match &mut self.0 {
            Repr::Inline(items) => {
                items.truncate(length);
                items.extend(core::iter::repeat_n(value, length - items.len()));
            }
            Repr::Heap(items) => items.resize(length, value),
        }
    }
}

impl<T: Element, const N: usize> Default for InlineVector<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Element + Clone, const N: usize> From<&[T]> for InlineVector<T, N> {
    fn from(slice: &[T]) -> Self {
        if slice.len() <= N {
            Self(Repr::Inline(slice.iter().cloned().collect()))
        } else {
            Self(Repr::Heap(Vector::from(slice)))
        }
    }
}

impl<T: Element, const N: usize> Deref for InlineVector<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match &self.0 {
            Repr::Inline(items) => items,
            Repr::Heap(items) => items,
        }
    }
}

impl<T: Element, const N: usize> DerefMut for InlineVector<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        match &mut self.0 {
            Repr::Inline(items) => items,
            Repr::Heap(items) => items,
        }
    }
}
