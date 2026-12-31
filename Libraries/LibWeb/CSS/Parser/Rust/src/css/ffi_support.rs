/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Shared utilities for C++/Rust FFI data.

use std::marker::PhantomData;

use crate::css::css_tokenizer::TokenizerInput;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StyleNestingParent {
    None,
    Style,
    Scope,
}

/// A strong reference C++ hands back, through a pointer `Arc::into_raw()` gave it, or null for none.
///
/// Only C++ makes one, so the reference is Rust's own once it is handed over, and dropping one releases it.
#[repr(transparent)]
pub struct OwnedArc<T> {
    pointer: *const T,
    owned: PhantomData<std::sync::Arc<T>>,
}

impl<T> OwnedArc<T> {
    fn take(&mut self) -> Option<std::sync::Arc<T>> {
        let pointer = std::mem::replace(&mut self.pointer, std::ptr::null());
        // SAFETY: A non-null pointer comes from `Arc::into_raw()`, and its reference is this handle's own.
        (!pointer.is_null()).then(|| unsafe { std::sync::Arc::from_raw(pointer) })
    }
}

impl<T> Drop for OwnedArc<T> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

/// An object C++ hands back, through a pointer `Box::into_raw()` gave it, or null for none.
///
/// Only C++ makes one, so the object is Rust's own once it is handed over, and dropping one drops it.
#[repr(transparent)]
pub struct OwnedBox<T> {
    pointer: *mut T,
    owned: PhantomData<Box<T>>,
}

impl<T> OwnedBox<T> {
    pub fn as_ref(&self) -> Option<&T> {
        // SAFETY: A non-null pointer comes from `Box::into_raw()`, and its object is this handle's own.
        unsafe { self.pointer.as_ref() }
    }

    fn take(&mut self) -> Option<Box<T>> {
        let pointer = std::mem::replace(&mut self.pointer, std::ptr::null_mut());
        // SAFETY: A non-null pointer comes from `Box::into_raw()`, and its object is this handle's own.
        (!pointer.is_null()).then(|| unsafe { Box::from_raw(pointer) })
    }
}

impl<T> Drop for OwnedBox<T> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

/// Text borrowed for `'a`, as Latin-1 bytes or UTF-16 code units.
///
/// Rust builds a view only from a borrowed slice, and C++ hands one over under the same contract: exactly one non-empty
/// pointer identifies `length` units that stay readable for `'a`.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiUtf16View<'a> {
    latin1: *const u8,
    utf16: *const u16,
    length: usize,
    units: PhantomData<TokenizerInput<'a>>,
}

impl Default for FfiUtf16View<'_> {
    fn default() -> Self {
        Self {
            latin1: std::ptr::null(),
            utf16: std::ptr::null(),
            length: 0,
            units: PhantomData,
        }
    }
}

impl<'a> FfiUtf16View<'a> {
    pub fn from_latin1(units: &'a [u8]) -> Self {
        Self {
            latin1: units.as_ptr(),
            length: units.len(),
            ..Self::default()
        }
    }

    pub fn from_utf16(units: &'a [u16]) -> Self {
        Self {
            utf16: units.as_ptr(),
            length: units.len(),
            ..Self::default()
        }
    }

    pub fn from_units(units: ak::Utf16StringUnits<'a>) -> Self {
        match units {
            ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => Self::from_latin1(units),
            ak::Utf16StringUnits::Utf16(units) => Self::from_utf16(units),
        }
    }

    pub fn is_empty(self) -> bool {
        self.length == 0
    }

    /// The viewed units, or none for a view that names both or neither kind of storage.
    pub fn units(self) -> Option<TokenizerInput<'a>> {
        // SAFETY: The view's contract keeps exactly one non-empty pointer readable for `length` units during `'a`.
        unsafe { TokenizerInput::from_raw_parts(self.latin1, self.utf16, self.length) }
    }

    pub fn to_utf16(self) -> Option<Vec<u16>> {
        let units = self.units()?;
        let mut output = Vec::with_capacity(units.len());
        units.append_to(&mut output);
        Some(output)
    }
}

pub fn ascii_lowercase(code_unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&code_unit) {
        code_unit + u16::from(b'a' - b'A')
    } else {
        code_unit
    }
}
