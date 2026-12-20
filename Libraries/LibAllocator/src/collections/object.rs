/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Element, Heap, Object, ObjectField, Role, Storage, Value};
use allocator_api2::boxed::Box;
use core::ops::{Deref, DerefMut};

/// Unique ownership of a reviewed native object.
///
/// ```compile_fail
/// use liballocator::NativeBox;
/// let bytes = NativeBox::new([0u8; 64]);
/// ```
///
/// Adding inline storage invalidates an object's field check, even
/// when the change is hidden behind a type alias or a generic wrapper.
///
/// ```compile_fail,E0277
/// use liballocator::{NativeObject, ObjectField};
/// #[derive(ObjectField)]
/// struct Cache<T> { entry: Option<T> }
/// type Text = [u16; 8];
/// unsafe impl NativeObject for Cache<Text> {}
/// ```
///
/// An approved field is not itself a native allocation.
///
/// ```compile_fail,E0277
/// use liballocator::{NativeBox, ObjectField};
/// #[derive(ObjectField)]
/// struct Size(u32);
/// let _ = NativeBox::new(Size(8));
/// ```
pub type NativeBox<T> = Owned<T, Object>;

/// Own one value using the same classification as a one-element [crate::Vector].
/// For example, a fixed array of pixels belongs to Data even when boxed.
/// See [NativeBox] for objects that need their own domain.
pub type BoxedValue<T> = Owned<T, Value>;

#[repr(transparent)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owned<T, K: Role<T>>(Box<T, Heap<T, K>>);

impl<T, K: Role<T>> Owned<T, K> {
    pub fn new(value: T) -> Self {
        Self(Box::new_in(value, Heap::NEW))
    }

    pub fn into_inner(this: Self) -> T {
        Box::into_inner(this.0)
    }

    /// Transfer the allocation to a raw owner. Recover it with [Self::from_raw].
    pub fn into_raw(this: Self) -> *mut T {
        Box::into_raw(this.0)
    }

    /// # Safety
    /// The caller must exclusively own the live allocation from [Self::into_raw]
    /// for the same value type and owner kind, with any pointer tags removed.
    pub unsafe fn from_raw(pointer: *mut T) -> Self {
        // SAFETY: The caller returns an allocation taken from this exact owner type.
        Self(unsafe { Box::from_raw_in(pointer, Heap::NEW) })
    }
}

impl<T: Element + Default> Default for BoxedValue<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T, K: Role<T>> Deref for Owned<T, K> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T, K: Role<T>> DerefMut for Owned<T, K> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

// SAFETY: As in a boxed slice, only a handle is stored inline.
unsafe impl<T, K: Role<T>> ObjectField for Owned<T, K> {}
unsafe impl<T, K: Role<T>> Element for Owned<T, K> {
    const STORAGE: Storage = Storage::Pointers;
}
