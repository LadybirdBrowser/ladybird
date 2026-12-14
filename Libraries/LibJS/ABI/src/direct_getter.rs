/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The data that describes a direct getter to the runtime and the JIT. All offsets are in bytes.
//! The compiler can copy this data to a background thread without access to the heap.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectGetterFields {
    pub wrapper_implementation: u32,
    pub implementation_value: u32,
    /// Without a receiver check only the shapes on which the native getter ran can be used.
    pub class: Option<DirectGetterClass>,
    pub value: DirectGetterValue,
}

/// The implementation has a 16-bit class id at `offset` in the inclusive range `first..=last`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassIdRange {
    pub offset: u32,
    pub first: u16,
    pub last: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectGetterClass {
    /// Every implementation has a class id, including those outside the range.
    Id(ClassIdRange),
    /// The wrapper's static host class, optionally including classes derived from it.
    Host { address: u64, subclasses: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrapperLink {
    Pointer,
    CompressedPointer,
    /// A compressed pointer. Return null for a link to the receiver itself.
    OtherThanSelf,
    /// A compressed pointer. Skip cells outside the given class by following their compressed
    /// pointer at `next`, or return null if there is no such link.
    OfClass {
        class: ClassIdRange,
        next: Option<u32>,
    },
    /// A pointer to storage containing a compressed pointer. Run the getter if either is missing.
    Lazy {
        offset: u32,
    },
}

/// An implementation with this bit set stores a fixed value at a different offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedUint32 {
    pub flags: u32,
    pub mask: u8,
    pub offset: u32,
}

/// An unsigned field cached at a particular generation. The embedder maintains the current generation
/// at a stable address. The fast path also requires the extra state byte to be zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uint32Cache {
    pub generation: u32,
    pub current_generation: u64,
    pub extra_state: u32,
    pub fixed: Option<FixedUint32>,
}

/// A live collection that caches a position in a linked list. The embedder guarantees that the weak
/// cursor and its index are valid at the current generation. All links are compressed cell pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedCursor {
    /// Only walk lists whose 16-bit mode at this offset is `mode_value`.
    pub mode: u32,
    pub mode_value: u16,
    pub root: u32,
    pub cell: u32,
    pub index: u32,
    /// The link from the root to the first cell, and from each cell to its successor.
    pub first: u32,
    pub next: u32,
    /// If present, skip cells outside this class.
    pub class: Option<ClassIdRange>,
}

/// An indexed getter of one exact host class. A current cache holds an optional array of compressed cell
/// pointers. An implementation with the fixed-length flag instead holds an array of full cell pointers.
/// A missing index or wrapper must go through the ordinary property lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectIndexedGetter {
    pub host_class: u64,
    pub wrapper_implementation: u32,
    pub main_world_wrapper: u32,
    pub weak_impl_value: u32,
    pub cache: Uint32Cache,
    pub length: u32,
    pub items: u32,
    /// Only read on implementations selected by `cache.fixed`.
    pub fixed_items: u32,
    /// Used when the live collection hasn't materialized an array.
    pub cursor: Option<IndexedCursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectGetterValue {
    /// The main world wrapper of a linked cell.
    Wrapper {
        link: WrapperLink,
        main_world_wrapper: u32,
        weak_impl_value: u32,
    },
    /// One bit of a byte, given by a mask.
    Flag(u8),
    /// Whether a compressed cell pointer is non-null.
    HasCompressedPointer,
    Float32,
    Float64,
    Int16,
    Int32,
    Uint8,
    Uint16,
    Uint32,
    CachedUint32(Uint32Cache),
    ImmutableUint16,
    ImmutableUint32,
}

impl DirectGetterValue {
    pub fn is_immutable(self) -> bool {
        matches!(self, Self::ImmutableUint16 | Self::ImmutableUint32)
    }
}
