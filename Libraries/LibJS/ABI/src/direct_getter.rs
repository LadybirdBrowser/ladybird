/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The data that describes a direct getter to the runtime and the JIT. All offsets are in bytes.
//! Each binding owns a static description shared by the interpreter and the background compiler.

/// A field in a wrapped implementation. The interpreter reads the offsets and scalar
/// kinds in place. The JIT can also inline the less common links and scalar loads.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectGetter {
    pub wrapper_implementation: u32,
    pub class: DirectGetterClass,
    pub field: DirectGetterField,
    pub wrappers: WrapperOffsets,
    pub receiver_wrapper: Option<u32>,
}

/// The receiver must have the given host class, or an implementation in the given id range.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DirectGetterClass {
    pub ids: ClassIdRange,
    pub host: u64,
    pub subclasses: bool,
}

/// The implementation's class id is in the inclusive range first..=last. Zero means no id check.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClassIdRange {
    pub offset: u32,
    pub first: u16,
    pub last: u16,
}

/// A field offset and how to read it. Only flags have a mask. Only pointers can have a nontrivial link.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectGetterField {
    pub offset: u32,
    pub kind: FieldKind,
    pub mask: u8,
    /// Whether a call can never change this field.
    pub immutable: bool,
    pub link: WrapperLink,
}

impl DirectGetterField {
    pub const fn new(offset: usize, kind: FieldKind) -> Self {
        assert!(offset <= i32::MAX as usize);
        let alignment = match kind {
            FieldKind::Pointer => size_of::<usize>(),
            FieldKind::CompressedPointer => size_of::<u32>(),
            _ => 1,
        };
        assert!(offset.is_multiple_of(alignment));
        Self {
            offset: offset as u32,
            kind,
            mask: 0,
            immutable: false,
            link: WrapperLink::Plain,
        }
    }

    pub const fn immutable(offset: usize, kind: FieldKind) -> Self {
        Self {
            immutable: true,
            ..Self::new(offset, kind)
        }
    }

    pub const fn flag(offset: usize, mask: u8) -> Self {
        assert!(mask.is_power_of_two());
        Self {
            mask,
            ..Self::new(offset, FieldKind::Flag)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FieldKind {
    Pointer,
    CompressedPointer,
    Flag,
    HasCompressedPointer,
    Float32,
    Float64,
    Int16,
    Int32,
    Uint8,
    Uint16,
    Uint32,
    IndexedLength,
}

impl FieldKind {
    pub fn is_wrapper(self) -> bool {
        matches!(self, Self::Pointer | Self::CompressedPointer)
    }
}

/// A wrappable points to a weak reference to its main world wrapper.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WrapperOffsets {
    pub main_world_wrapper: u32,
    pub weak_impl_value: u32,
}

/// How to follow a pointer before looking up its wrapper.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WrapperLink {
    #[default]
    Plain,
    /// Return null for a link to the receiver itself.
    OtherThanSelf,
    /// Skip cells outside the given class by following their compressed pointer at `next`,
    /// or return null if there is no such link.
    OfClass { class: ClassIdRange, next: Option<u32> },
    /// A pointer to storage containing a compressed pointer to a cell that holds its main world wrapper at `wrapper`.
    /// Run the getter if any of them is missing.
    Lazy { offset: u32, wrapper: u32 },
}

/// Indexed properties of the listed exact host classes, whose implementations hold their main world wrappers.
/// The embedder keeps a read-only view of either a single item or an array of compressed pointers to wrappables.
/// A stale generation or a missing index requires ordinary lookup.
/// The embedder vouches that an index at or past a current, known length has no own property on the wrapper. This
/// holds for legacy platform objects, whose [[DefineOwnProperty]] at an array index fails or runs the indexed
/// property setter, so a read there goes to the prototype chain.
/// Compiled code then walks the prototypes the receiver's shape stores, so the classes have no hooks for
/// [[GetPrototypeOf]], [[Get]] or [[HasProperty]], which registration asserts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectIndexedGetter {
    pub classes: &'static [u64],
    pub wrapper_implementation: u32,
    pub main_world_wrapper: u32,
    /// How to find the wrapper of an item.
    pub item_wrappers: WrapperOffsets,
    pub generation: u32,
    pub current_generation: u64,
    pub length: u32,
    /// The first item of the array, or null where there is none.
    pub items: u32,
    /// Where the 32-bit length of the array is from its first item. Reads of the array are checked against it, and not
    /// against `length`, which can be known without an array.
    pub items_length: i32,
    /// When the array is absent, only a non-null entry at this exact index is usable.
    pub cached_item: u32,
    pub cached_index: u32,
    pub fixed: Option<FixedIndexedStorage>,
}

/// Implementations with this flag set have an array that never changes, whatever its generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedIndexedStorage {
    pub flags: u32,
    pub mask: u8,
}
