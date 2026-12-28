/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use super::cell::CellHeader;
use super::function_object::FunctionObject;
use super::member::NullableMember;
use crate::layout_forward::Symbol;

#[repr(C)]
pub struct Accessor {
    pub header: CellHeader,
    /// NB: The fields the interpreter does not read come first, in the bytes after the header.
    /// What the accessor is, and the functions of a NativeAccessor that were not made yet (see `accessor_flag`). The
    /// getter or setter field of a part that was not made yet is null.
    pub flags: Cell<u8>,
    pub cached_value_key: NullableMember<Symbol>,
    pub getter: NullableMember<FunctionObject>,
    pub setter: NullableMember<FunctionObject>,
}

const _: () = assert!(size_of::<Accessor>() == 24);

/// The bits of Accessor::flags.
pub mod accessor_flag {
    /// The getter of a NativeAccessor was not made yet.
    pub const LAZY_GETTER: u8 = 1 << 0;
    /// The setter of a NativeAccessor was not made yet.
    pub const LAZY_SETTER: u8 = 1 << 1;
    /// The functions of a NativeAccessor are accessors of a global object (see IS_GLOBAL_OBJECT_ACCESSOR).
    pub const OF_GLOBAL_OBJECT: u8 = 1 << 2;
    /// The value of a cached accessor is kept on the receiver, not on the holder of the accessor.
    pub const CACHE_ON_RECEIVER: u8 = 1 << 3;
    /// The accessor is a NativeAccessor that the properties of objects of every realm share, which nothing changes.
    pub const SHARED: u8 = 1 << 4;
    /// The accessor is a shared NativeAccessor that stands in the property of a native method for the function, which
    /// the first lookup of the property makes (see Object::define_lazy_native_function()). Nothing else sees it.
    pub const FUNCTION_PLACEHOLDER: u8 = 1 << 5;
    /// The accessor is the shared NativeAccessor that stands in every property of a static property table for the value
    /// that the first lookup of the property makes (see Object::make_static_property()). Nothing else sees it.
    pub const STATIC_PLACEHOLDER: u8 = 1 << 6;
}

/// The getter or the setter of an accessor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AccessorPart {
    Getter,
    Setter,
}

impl AccessorPart {
    /// The flag of a NativeAccessor whose part was not made yet.
    pub const fn lazy_flag(self) -> u8 {
        match self {
            Self::Getter => accessor_flag::LAZY_GETTER,
            Self::Setter => accessor_flag::LAZY_SETTER,
        }
    }
}
