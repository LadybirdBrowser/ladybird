/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Static, read-only storage primitives for compile-time parsed UA style sheets.
//!
//! Data built with these primitives lives in read-only segments of `liblagom-web` and uses
//! immortal reference counts so renderer processes share the same OS pages without per-process
//! heap allocations or atomic refcount writes.

use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

/// Reference count of a static allocation that lives for the lifetime of the process.
pub const IMMORTAL_ARC_REFERENCES: usize = usize::MAX;

/// A slice that is either heap-allocated (`Box<[T]>`) or a static slice in `.rodata`.
#[derive(Debug)]
pub enum StaticSlice<T: 'static> {
    Owned(Box<[T]>),
    Static(&'static [T]),
}

impl<T: 'static> StaticSlice<T> {
    pub const fn from_static(slice: &'static [T]) -> Self {
        Self::Static(slice)
    }

    pub const fn empty() -> Self {
        Self::Static(&[])
    }

    pub fn as_slice(&self) -> &[T] {
        match self {
            Self::Owned(boxed) => boxed,
            Self::Static(slice) => slice,
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match self {
            Self::Owned(boxed) => boxed,
            Self::Static(slice) => {
                assert!(slice.is_empty(), "cannot mutably borrow a non-empty static slice");
                &mut []
            }
        }
    }

    pub fn into_vec(self) -> Vec<T> {
        match self {
            Self::Owned(boxed) => boxed.into_vec(),
            Self::Static(slice) => {
                assert!(slice.is_empty(), "cannot take ownership of a non-empty static slice");
                Vec::new()
            }
        }
    }

    pub fn is_static(&self) -> bool {
        matches!(self, Self::Static(_))
    }

    pub fn heap_bytes(&self) -> usize {
        match self {
            Self::Owned(boxed) => size_of_val(&**boxed),
            Self::Static(_) => 0,
        }
    }
}

impl<T: 'static> Default for StaticSlice<T> {
    fn default() -> Self {
        Self::Static(&[])
    }
}

impl<T: 'static> Deref for StaticSlice<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: 'static> AsRef<[T]> for StaticSlice<T> {
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: Clone + 'static> Clone for StaticSlice<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Owned(boxed) => Self::Owned(boxed.clone()),
            Self::Static(slice) => Self::Static(slice),
        }
    }
}

impl<T: PartialEq + 'static> PartialEq for StaticSlice<T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl<T: Eq + 'static> Eq for StaticSlice<T> {}

impl<T: 'static> From<Box<[T]>> for StaticSlice<T> {
    fn from(boxed: Box<[T]>) -> Self {
        Self::Owned(boxed)
    }
}

impl<T: 'static> From<Vec<T>> for StaticSlice<T> {
    fn from(vec: Vec<T>) -> Self {
        if vec.is_empty() {
            Self::Static(&[])
        } else {
            Self::Owned(vec.into_boxed_slice())
        }
    }
}

impl<'a, T: 'static> IntoIterator for &'a StaticSlice<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

/// The allocation layout of a [`StaticArc<T>`]: a reference count followed by the value.
#[repr(C)]
pub struct StaticArcInner<T> {
    references: AtomicUsize,
    data: T,
}

impl<T> StaticArcInner<T> {
    pub const fn new_static(data: T) -> Self {
        Self {
            references: AtomicUsize::new(IMMORTAL_ARC_REFERENCES),
            data,
        }
    }
}

/// An 8-byte reference-counted pointer to an immutable `T`, supporting both heap allocations
/// and immortal static allocations in read-only memory.
#[repr(transparent)]
pub struct StaticArc<T: 'static> {
    inner: NonNull<StaticArcInner<T>>,
}

const _: () = assert!(size_of::<StaticArc<u8>>() == 8);
const _: () = assert!(size_of::<Option<StaticArc<u8>>>() == 8);

// SAFETY: The payload is immutable while shared and its reference count is atomic.
unsafe impl<T: Send + Sync + 'static> Send for StaticArc<T> {}
unsafe impl<T: Send + Sync + 'static> Sync for StaticArc<T> {}

impl<T: 'static> StaticArc<T> {
    pub fn new(data: T) -> Self {
        let inner = Box::new(StaticArcInner {
            references: AtomicUsize::new(1),
            data,
        });
        Self {
            // SAFETY: Box::into_raw is always non-null.
            inner: unsafe { NonNull::new_unchecked(Box::into_raw(inner)) },
        }
    }

    pub const fn from_static(inner: &'static StaticArcInner<T>) -> Self {
        Self {
            // SAFETY: A &'static reference is always non-null and valid for 'static.
            inner: NonNull::from_ref(inner),
        }
    }

    pub fn is_static(&self) -> bool {
        // SAFETY: The pointer is live while any StaticArc exists.
        unsafe { self.inner.as_ref().references.load(Ordering::Relaxed) == IMMORTAL_ARC_REFERENCES }
    }

    pub fn ptr_eq(first: &Self, second: &Self) -> bool {
        first.inner == second.inner
    }

    pub fn as_ptr(this: &Self) -> *const T {
        // SAFETY: The pointer is live while `this` exists.
        unsafe { &raw const this.inner.as_ref().data }
    }

    #[cfg(test)]
    pub(crate) fn strong_count(this: &Self) -> usize {
        // SAFETY: The pointer is live while `this` exists.
        unsafe { this.inner.as_ref().references.load(Ordering::Relaxed) }
    }

    pub fn get_mut(this: &mut Self) -> Option<&mut T> {
        // SAFETY: Exclusive borrow of `this`; check uniqueness.
        let inner = unsafe { this.inner.as_ref() };
        if inner.references.load(Ordering::Acquire) != 1 {
            return None;
        }
        // SAFETY: Count is 1, so no other handle exists and it is not immortal.
        Some(unsafe { &mut this.inner.as_mut().data })
    }

    pub fn make_mut(this: &mut Self) -> &mut T
    where
        T: Clone,
    {
        // SAFETY: Exclusive borrow of `this`; check uniqueness.
        let is_unique = unsafe { this.inner.as_ref().references.load(Ordering::Acquire) == 1 };
        if !is_unique {
            *this = Self::new((**this).clone());
        }
        // SAFETY: `this` is now uniquely owned and heap-allocated.
        unsafe { &mut this.inner.as_mut().data }
    }
}

impl<T: 'static> Deref for StaticArc<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: The inner allocation is live while `self` exists.
        unsafe { &self.inner.as_ref().data }
    }
}

impl<T: 'static> Clone for StaticArc<T> {
    fn clone(&self) -> Self {
        // SAFETY: The inner allocation is live while `self` exists.
        let references = unsafe { &self.inner.as_ref().references };
        if references.load(Ordering::Relaxed) != IMMORTAL_ARC_REFERENCES {
            let previous = references.fetch_add(1, Ordering::Relaxed);
            if previous > isize::MAX as usize {
                std::process::abort();
            }
        }
        Self { inner: self.inner }
    }
}

impl<T: 'static> Drop for StaticArc<T> {
    fn drop(&mut self) {
        // SAFETY: The inner allocation is live until the last handle drops.
        let references = unsafe { &self.inner.as_ref().references };
        if references.load(Ordering::Relaxed) == IMMORTAL_ARC_REFERENCES {
            return;
        }
        if references.fetch_sub(1, Ordering::Release) != 1 {
            return;
        }
        let _ = references.load(Ordering::Acquire);
        // SAFETY: Last reference; allocation was created with Box::new in StaticArc::new.
        drop(unsafe { Box::from_raw(self.inner.as_ptr()) });
    }
}

impl<T: Default + 'static> Default for StaticArc<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: std::fmt::Debug + 'static> std::fmt::Debug for StaticArc<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(formatter)
    }
}

/// A compile-time layout matching [`crate::css::thin_slice::ThinSlice<T>`]: a `usize` length
/// immediately followed by `N` elements.
#[repr(C)]
pub struct StaticThinSlice<T, const N: usize> {
    #[allow(dead_code, reason = "read through the pointer to the elements, which it precedes")]
    length: usize,
    pub(crate) elements: [T; N],
}

impl<T, const N: usize> StaticThinSlice<T, N> {
    pub const fn new(elements: [T; N]) -> Self {
        Self { length: N, elements }
    }
}

/// An entry in the compile-time table of style atoms used by the UA style sheets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticAtomEntry {
    /// A raw name (tag, attribute, namespace URI, prefix, class, etc.) as UTF-16 code units.
    Raw(&'static [u16]),
    /// A qualified name `(namespace_atom_id, local_atom_id)`.
    Qualified { namespace: u32, local: u32 },
    /// A number no UA atom has, which stays unused so that every later number keeps its place.
    Reserved,
}

/// Which of the built-in UA style sheets to retrieve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UserAgentStyleSheetKind {
    Default = 0,
    QuirksMode = 1,
    MathML = 2,
    SVG = 3,
}

/// All four compile-time parsed UA style sheets and their shared atom table.
pub struct PreparsedUserAgentStyleSheets {
    pub atoms: &'static [StaticAtomEntry],
    pub default: &'static crate::css::parser::syntax_parser::ParsedStyleSheet,
    pub quirks_mode: &'static crate::css::parser::syntax_parser::ParsedStyleSheet,
    pub mathml: &'static crate::css::parser::syntax_parser::ParsedStyleSheet,
    pub svg: &'static crate::css::parser::syntax_parser::ParsedStyleSheet,
}

// SAFETY: Every field is a &'static reference to immutable Sync data.
unsafe impl Sync for PreparsedUserAgentStyleSheets {}

static PREPARSED_UA_STYLESHEETS: AtomicPtr<PreparsedUserAgentStyleSheets> = AtomicPtr::new(std::ptr::null_mut());

/// Registers the compile-time parsed UA style sheets for this process.
///
/// Must be called before `ProcessAtoms::default()` is first initialized (typically from a
/// library static initializer before `main()`).
pub fn register_preparsed_ua_stylesheets(sheets: &'static PreparsedUserAgentStyleSheets) {
    PREPARSED_UA_STYLESHEETS.store(std::ptr::from_ref(sheets).cast_mut(), Ordering::Release);
}

/// Returns the registered compile-time parsed UA style sheets, if any.
pub fn preparsed_ua_stylesheets() -> Option<&'static PreparsedUserAgentStyleSheets> {
    let pointer = PREPARSED_UA_STYLESHEETS.load(Ordering::Acquire);
    // SAFETY: Any non-null pointer was stored from a &'static PreparsedUserAgentStyleSheets.
    unsafe { pointer.as_ref() }
}
