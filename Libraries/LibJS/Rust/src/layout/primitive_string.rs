/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, UnsafeCell};

use super::cell::{CellHeader, CellHeaderTail};
use crate::layout_forward::StringStorage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DeferredKind {
    None,
    Rope,
    Substring,
    /// Repetitions of a non-empty flat pattern, with the total length in the string header.
    Repeated,
    // NB: The inline kinds come last. The interpreter and JIT recognize them with one comparison.
    /// The ASCII characters are stored in the string cell itself, and only copied into a UTF-16 string when something
    /// needs a string of its own.
    Inline,
    /// Latin-1 bytes stored after the header.
    InlineLatin1,
    /// Native UTF-16 code units stored after the header.
    InlineUtf16,
}

/// The bits of PrimitiveString::deferred_kind_and_flags that hold its DeferredKind.
pub const DEFERRED_KIND_MASK: u8 = 0b111;

/// The flag of PrimitiveString::deferred_kind_and_flags that says the string is interned: it is the only interned
/// string with its contents, so two interned strings are equal if and only if they are the same string.
pub const INTERNED_FLAG: u8 = 1 << 7;

/// The string was read or compared without resolving it. Resolve it on repeated access.
pub const ACCESSED_WHILE_DEFERRED_FLAG: u8 = 1 << 6;

/// A string value. Deferred strings resolve into a UTF-16 string when their contents are needed.
#[repr(C)]
pub struct PrimitiveString {
    /// LibGC leaves the first word of the cell to the string. Its DeferredKind selects the active field.
    pub storage: UnsafeCell<StringStorage>,
    pub header: CellHeaderTail,
    /// The DeferredKind in the bits of DEFERRED_KIND_MASK, INTERNED_FLAG and ACCESSED_WHILE_DEFERRED_FLAG. They share a byte
    /// since the cell has no other room for the flags.
    pub deferred_kind_and_flags: Cell<u8>,
    pub length_in_utf16_code_units: Cell<u32>,
}

const _: () = {
    assert!(core::mem::offset_of!(PrimitiveString, header) == core::mem::offset_of!(CellHeader, identity_hash_state));
    assert!(size_of::<PrimitiveString>() == 16);
};

/// The number of bytes used when assembling a short Latin-1 string in a fixed-size buffer.
pub const INLINE_STRING_CAPACITY: usize = 32;

/// OPTIMIZATION: The code units follow the header in a fixed-size cell. Each capacity has
///               its own class and allocator. All classes store bytes or u16s at the same offset.
#[repr(C)]
pub struct InlineString {
    pub base: PrimitiveString,
    pub characters: [u16; INLINE_STRING_CAPACITY / 2],
}

const _: () = assert!(size_of::<InlineString>() == 48);
