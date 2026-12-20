/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::Domain;
use core::ptr::NonNull;
#[cfg(feature = "std")]
use std::{boxed::Box, rc::Rc, string::String, sync::Arc, vec::Vec};

/// The kinds of backing storage that an element may select. A collection
/// can never select an object, code, layout or opaque domain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Storage {
    Data,
    Pointers,
    Records,
}

impl Storage {
    pub const fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Data, Self::Data) => Self::Data,
            (Self::Pointers, Self::Pointers) => Self::Pointers,
            _ => Self::Records,
        }
    }

    pub const fn domain(self) -> Domain {
        match self {
            Self::Data => Domain::Data,
            Self::Pointers => Domain::Pointers,
            Self::Records => Domain::Records,
        }
    }
}

/// A field that can live inside a native object. Derive this on a struct
/// or enum to check each of its fields. It does not grant permission to
/// allocate the type in the object domain.
///
/// Unlike [Element], this deliberately excludes arrays and inline
/// buffers. Use a typed handle for their contents.
///
/// ```compile_fail,E0277
/// use liballocator::ObjectField;
/// type Payload = [u8; 16];
/// #[derive(ObjectField)]
/// struct Header { flags: u32, name: Option<Payload> }
/// ```
///
/// ```compile_fail,E0277
/// use liballocator::ObjectField;
/// #[derive(ObjectField)]
/// enum State { Empty, Pending { text: [u16; 8] } }
/// ```
///
/// # Safety
/// Check every possible representation, including after mutation. No
/// inline storage for untrusted buffers may be reachable by value. An
/// out-of-line allocation has its own independent classification.
pub unsafe trait ObjectField {}

/// An individually allocated, fixed-size native object.
/// Derive [ObjectField] to check its fields, then opt in explicitly.
///
/// ```
/// use liballocator::{NativeObject, ObjectField};
/// #[derive(ObjectField)]
/// struct Job { next: *const Job, id: u64 }
/// // SAFETY: One fixed-size work item with no inline buffers.
/// unsafe impl NativeObject for Job {}
/// ```
///
/// A type cannot both derive [Element] and opt into native allocation.
/// To store objects in a collection, store their owning handles.
///
/// ```compile_fail,E0119
/// use liballocator::{Element, NativeObject};
///
/// #[derive(Element, liballocator::ObjectField)]
/// struct Node { parent: *const Node }
/// unsafe impl NativeObject for Node {}
/// ```
///
/// ```compile_fail,E0119
/// use liballocator::{Element, NativeObject};
///
/// #[derive(Element, liballocator::ObjectField)]
/// struct Node<T> { parent: *const T }
/// unsafe impl<T> NativeObject for Node<T> {}
/// ```
///
/// # Safety
/// Opt in only at the type definition, after reviewing the representation.
/// The object must not be a buffer, inline user-controlled bytes or a table
/// of handles. Keep these in separate classified allocations. Never
/// implement [Element] manually for a native object.
pub unsafe trait NativeObject: ObjectField {}

/// Storage of a value **in a collection**. Prefer `#[derive(Element)]`.
/// The derive visits every field, including fields of enum variants.
/// Unknown types cannot silently enter a classified vector.
///
/// ```
/// use liballocator::{Element, Storage};
/// #[derive(Element)]
/// struct Entry<'a> {
///     name: &'a str,
///     count: usize,
/// }
/// assert_eq!(Entry::STORAGE, Storage::Records);
/// assert_eq!(<&[u16]>::STORAGE, Storage::Pointers);
/// ```
///
/// ```compile_fail
/// use liballocator::Element;
/// #[derive(Element)]
/// struct Row<T: Element> { key: u32, payload: T }
/// struct Unknown(usize);
/// let _ = Row::<Unknown>::STORAGE;
/// ```
///
/// State the required bounds on by-value type parameters. Handles
/// refer to separately stored values and need no such bound.
///
/// ```
/// use liballocator::{Element, Storage};
/// #[derive(Element)]
/// struct Link<T: Element> { key: T, next: *const Self }
/// assert_eq!(Link::<u32>::STORAGE, Storage::Records);
/// ```
///
/// Recursive fields must also have a known representation.
///
/// ```compile_fail
/// use liballocator::Element;
/// struct Unknown<T>(*const T);
/// #[derive(Element)]
/// struct Node<T: Element> { key: T, next: Unknown<Self> }
/// let _ = Node::<u32>::STORAGE;
/// ```
///
/// A union cannot be classified from its fields.
///
/// ```compile_fail
/// use liballocator::Element;
/// #[derive(Element)]
/// union Overlay { pointer: *const u8, bits: usize }
/// ```
///
/// # Safety
/// Data must never contain a pointer, handle or encoded reference. Pointers
/// is for handles and their metadata. Use Records for mixed representations.
/// This contract applies to every valid value, including after mutation.
/// Re-audit a manual implementation whenever its representation changes.
pub unsafe trait Element {
    const STORAGE: Storage;
}

macro_rules! data {
    ($($t:ty),* $(,)?) => {$(
        // SAFETY: One fixed-size scalar, with no inline buffer.
        unsafe impl ObjectField for $t {}
        // SAFETY: These primitives have no reference fields.
        unsafe impl Element for $t {
            const STORAGE: Storage = Storage::Data;
        }
    )*};
}

data!(
    (),
    bool,
    char,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    f32,
    f64,
);

macro_rules! handles {
    ($($t:ty),* $(,)?) => {$(
        // SAFETY: Pointees are never stored inline.
        unsafe impl<T: ?Sized> ObjectField for $t {}
        // SAFETY: Only a handle and optional metadata are stored inline.
        unsafe impl<T: ?Sized> Element for $t {
            const STORAGE: Storage = Storage::Pointers;
        }
    )*};
}

handles!(&T, &mut T, *const T, *mut T, NonNull<T>,);

// SAFETY: Every stored value is a pointer, including after an atomic update.
unsafe impl<T> Element for core::sync::atomic::AtomicPtr<T> {
    const STORAGE: Storage = Storage::Pointers;
}

#[cfg(feature = "std")]
handles!(Box<T>, Arc<T>, Rc<T>, std::rc::Weak<T>, std::sync::Weak<T>);

// SAFETY: Both owners keep their elements in separate allocations.
#[cfg(feature = "std")]
unsafe impl<T> Element for Vec<T> {
    const STORAGE: Storage = Storage::Pointers;
}

#[cfg(feature = "std")]
unsafe impl Element for String {
    const STORAGE: Storage = Storage::Pointers;
}

// SAFETY: Each wrapper holds only checked fields and scalar metadata.
unsafe impl<T: ObjectField> ObjectField for Option<T> {}
unsafe impl<T: ObjectField> ObjectField for core::ops::Range<T> {}
unsafe impl<T: ObjectField> ObjectField for core::cell::Cell<T> {}
unsafe impl<T: ObjectField> ObjectField for core::cell::UnsafeCell<T> {}
unsafe impl<A: ObjectField, B: ObjectField> ObjectField for (A, B) {}
unsafe impl<T> ObjectField for core::marker::PhantomData<T> {}
unsafe impl<T> ObjectField for core::sync::atomic::AtomicPtr<T> {}

#[cfg(feature = "std")]
mod object_fields {
    use super::*;
    // SAFETY: The elements and code units are stored separately.
    unsafe impl<T> ObjectField for Vec<T> {}
    unsafe impl ObjectField for String {}
}

// SAFETY: The wrapper adds no other payload to its elements.
unsafe impl<T: Element, const N: usize> Element for [T; N] {
    const STORAGE: Storage = T::STORAGE;
}

unsafe impl<T: Element> Element for Option<T> {
    const STORAGE: Storage = T::STORAGE;
}

// SAFETY: Mutation can only replace the stored value with another T.
unsafe impl<T: Element> Element for core::cell::Cell<T> {
    const STORAGE: Storage = T::STORAGE;
}

// SAFETY: An unsynchronized cell stores an optional T. Its allocation
// must already have room for the eventual value before initialization.
unsafe impl<T: Element> Element for core::cell::OnceCell<T> {
    const STORAGE: Storage = T::STORAGE;
}

// SAFETY: UnsafeCell is transparent. The classification of T must
// already cover all of its valid states, including after mutation.
unsafe impl<T: Element> Element for core::cell::UnsafeCell<T> {
    const STORAGE: Storage = T::STORAGE;
}

unsafe impl<T: Element> Element for core::ops::Range<T> {
    const STORAGE: Storage = T::STORAGE;
}

unsafe impl<A: Element, B: Element> Element for (A, B) {
    const STORAGE: Storage = A::STORAGE.combine(B::STORAGE);
}
