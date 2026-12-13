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
pub enum WrapperFilter {
    None,
    /// Return null for a link to the receiver itself.
    OtherThanSelf,
    /// Return null outside a range of class ids.
    Class(ClassIdRange),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectGetterValue {
    /// The main world wrapper of a cell pointer, or null for a null field.
    Wrapper {
        compressed: bool,
        main_world_wrapper: u32,
        weak_impl_value: u32,
        filter: WrapperFilter,
    },
    /// One bit of a byte, given by a mask.
    Flag(u8),
    Uint8,
    Uint16,
    Uint32,
    ImmutableUint16,
    ImmutableUint32,
}

impl DirectGetterValue {
    pub fn is_immutable(self) -> bool {
        matches!(self, Self::ImmutableUint16 | Self::ImmutableUint32)
    }
}
