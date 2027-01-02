/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use super::cell::{CellHeader, CellKind, CellState};
use super::member::Member;
use super::shape::Shape;
use super::value::Value;
use crate::layout_forward::TypedArrayBaseStorage;

pub mod object_flag {
    pub const IS_EXTENSIBLE: u16 = 1 << 0;
    pub const IS_RAW_NATIVE_FUNCTION: u16 = 1 << 1;
    pub const HAS_MAGICAL_LENGTH_PROPERTY: u16 = 1 << 2;
    pub const IS_TYPED_ARRAY: u16 = 1 << 3;
    pub const MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS: u16 = 1 << 4;
    pub const HAS_STATIC_PLACEHOLDERS: u16 = 1 << 5;
    pub const IS_ECMASCRIPT_FUNCTION_OBJECT: u16 = 1 << 6;
    pub const IS_FUNCTION: u16 = 1 << 7;
    pub const REQUIRES_SLOW_ADD_OWN_PROPERTY: u16 = 1 << 8;
    pub const IS_PLATFORM_OBJECT: u16 = 1 << 9;
    pub const IS_DIRECT_GETTER_FUNCTION: u16 = 1 << 10;
    pub const IS_GLOBAL_OBJECT: u16 = 1 << 11;
    pub const HAS_UNIMPLEMENTED_PROPERTIES: u16 = 1 << 12;
    pub const IS_HTMLDDA: u16 = 1 << 13;
    pub const IS_GLOBAL_OBJECT_ACCESSOR: u16 = 1 << 14;
    /// The object has other properties than those of its shape, so nothing may cache that the shape lacks one.
    pub const HAS_PROPERTIES_BEYOND_SHAPE: u16 = 1 << 15;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IndexedStorageKind {
    // The JIT tests these together with the object flags that follow the storage kind.
    Packed = 0,
    None,
    Holey = 2,
    Dictionary,
    /// Packed and holey data properties with uniform non-default attributes. All are
    /// enumerable and non-configurable. Only the sealed kinds are writable. Keeping
    /// these distinct excludes them from stores checking for Packed or Holey.
    Sealed,
    Frozen,
    HoleySealed,
    HoleyFrozen,
    /// Packed elements with default attributes in immutable storage.
    /// A write must first give the object its own copy.
    Shared,
}

/// The bits of Object::class_bits of an array.
pub mod array_flags {
    pub const LENGTH_NOT_WRITABLE: u8 = 1 << 0;
    pub const IS_PROXY_TARGET: u8 = 1 << 1;

    const _: () = assert!((LENGTH_NOT_WRITABLE | IS_PROXY_TARGET) & super::typed_array_kind::TAG == 0);
}

/// Packed and holey indexed storage keeps its capacity in a header right in front of the first element.
pub const INDEXED_ELEMENTS_HEADER_SIZE: usize = size_of::<u32>();

/// An object starts with the shape and the array-like size in the first word of its cell header, which LibGC leaves
/// to the cell, followed by the rest of the header.
#[repr(C)]
pub struct Object {
    pub shape: Member<Shape>,
    pub indexed_array_like_size: Cell<u32>,
    /// See CellHeader::identity_hash_state.
    pub identity_hash_state: Cell<u8>,
    pub state: Cell<CellState>,
    pub kind: CellKind,
    pub indexed_storage_kind: Cell<IndexedStorageKind>,
    pub flags: Cell<u16>,
    /// How many named property values the inline storage holds. It comes right after the object, in the cells of the
    /// classes that make room for it.
    pub inline_named_capacity: Cell<u8>,
    /// The builtin of a function object plus one (zero for none), ecmascript_function_flags for an ECMAScript
    /// function object, array_flags for an array or typed_array_kind::TAG and the kind for a typed array.
    /// Zero for other objects. Only typed arrays have both high bits set.
    pub class_bits: Cell<u8>,
    /// Points at the inline storage until the object needs more room.
    pub named_properties: Cell<*mut Value>,
    /// The packed or holey elements. A plain object has its inline storage start here instead, as long as
    /// `named_properties` points at this word, and moves it out of the way for its first indexed property. Nothing may
    /// read this word of a plain object without knowing that the object has packed, holey or dictionary indexed
    /// storage. An array always has a dedicated word here, null when it has no storage.
    pub indexed_elements: Cell<*mut Value>,
    pub inline_named_storage: [Cell<Value>; 0],
}

const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(Object, identity_hash_state) == offset_of!(CellHeader, identity_hash_state));
    assert!(offset_of!(Object, state) == offset_of!(CellHeader, state));
    assert!(offset_of!(Object, kind) == offset_of!(CellHeader, kind));
};

const _: () = assert!(size_of::<Object>() == 32);
const _: () = assert!(core::mem::offset_of!(Object, inline_named_storage) == size_of::<Object>());

/// Mirrors JS::TypedArrayBase::Kind, in the order of JS_ENUMERATE_TYPED_ARRAYS.
pub mod typed_array_kind {
    /// Distinguish typed arrays from all other objects in Object::class_bits. This lets a single comparison check
    /// both that a value is a typed array and that it has the expected kind.
    pub const TAG: u8 = 0xc0;

    pub const UINT8: u8 = 0;
    pub const UINT8_CLAMPED: u8 = 1;
    pub const UINT16: u8 = 2;
    pub const UINT32: u8 = 3;
    pub const BIG_UINT64: u8 = 4;
    pub const INT8: u8 = 5;
    pub const INT16: u8 = 6;
    pub const INT32: u8 = 7;
    pub const BIG_INT64: u8 = 8;
    pub const FLOAT16: u8 = 9;
    pub const FLOAT32: u8 = 10;
    pub const FLOAT64: u8 = 11;
}

pub const TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID: usize = usize::MAX;

/// What a view, a typed array or a DataView, sees of its buffer. Both keep it right after their object, so compiled
/// code reads it alike in both.
#[repr(C)]
pub struct ViewWindow {
    /// The length of a typed array, in elements, or the byte length of a DataView, if it has one: otherwise it is auto
    /// or detached, as `length_alternative` says (see `ByteLength::into_parts()`), and this is zero.
    pub length: Cell<usize>,
    /// How far int32 indices reach into the view through `cached_data_offset`, which is what the interpreter and
    /// compiled code check them against, as unsigned: the length, or 2^31 if that is less, which no int32 index
    /// reaches. Zero while there is no cached offset.
    pub indexable_length: Cell<u32>,
    pub length_alternative: Cell<u8>,
    pub byte_offset: Cell<usize>,
    /// The offset of the view's data in the cage, while its buffer can say where that is (see
    /// `ArrayBuffer::cacheable_view_data_offset()`), and `TYPED_ARRAY_CACHED_DATA_OFFSET_INVALID` otherwise.
    pub cached_data_offset: Cell<usize>,
}

#[repr(C)]
pub struct TypedArrayBase {
    pub base: Object,
    pub window: ViewWindow,
    /// The interpreter dispatches on the untagged kind.
    pub kind: u8,
    pub element_size: Cell<u8>,
    pub storage: TypedArrayBaseStorage,
}
