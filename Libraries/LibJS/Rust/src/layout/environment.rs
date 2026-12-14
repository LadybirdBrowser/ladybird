/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use super::buffer::InterpreterBuffer;
use super::cell::{CellHeader, CellHeaderTail, Gc};
use super::member::NullableMember;
use super::object::Object;
use super::value::Value;
use crate::layout_forward::{
    DeclarativeEnvironmentRareDataStorage, EnvironmentShapeStorage, ObjectEnvironment, PrivateEnvironmentStorage,
};

/// Set in an immutable binding's flags when assigning to it throws in sloppy mode code too.
pub const BINDING_FLAG_STRICT: u8 = 1 << 0;
/// Set in a binding's flags when the binding can be assigned to.
pub const BINDING_FLAG_MUTABLE: u8 = 1 << 1;
pub const BINDING_FLAG_CAN_BE_DELETED: u8 = 1 << 2;
/// A var binding that starts out initialized, unlike a binding in the temporal dead zone.
pub const BINDING_FLAG_INITIALIZED_TO_UNDEFINED: u8 = 1 << 3;

#[repr(C)]
pub struct Environment {
    pub outer: NullableMember<Environment>,
    /// The shape of a declarative environment (null for other environments).
    pub shape: NullableMember<EnvironmentShape>,
    pub header: CellHeaderTail,
    pub this_binding_status: Cell<u8>,
    pub permanently_screwed_by_eval: Cell<bool>,
    pub declarative: Cell<bool>,
    /// How many binding values a declarative environment has room for in its cell, after the fields of its class. Zero
    /// if it keeps them elsewhere.
    pub inline_binding_capacity: Cell<u8>,
}

const _: () = assert!(size_of::<Environment>() == 16);

#[repr(C)]
pub struct DeclarativeEnvironment {
    pub base: Environment,
    /// The first binding value, in the cell or in value storage (see runtime::value_storage).
    pub binding_values: Cell<*mut Value>,
    pub binding_count: Cell<u32>,
    pub rare_data: NullableMember<DeclarativeEnvironmentRareData>,
}

const _: () = assert!(size_of::<DeclarativeEnvironment>() == 32);

/// The declarative environment of a global environment. Caches of global variables hold on to its serial number, which
/// changes when the bindings do.
#[repr(C)]
pub struct GlobalDeclarativeEnvironment {
    pub base: DeclarativeEnvironment,
    pub serial_number: Cell<u64>,
}

#[repr(C)]
pub struct DeclarativeEnvironmentRareData {
    pub header: CellHeader,
    pub binding_flags: InterpreterBuffer<u8>,
    pub storage: DeclarativeEnvironmentRareDataStorage,
}

#[repr(C)]
pub struct GlobalEnvironment {
    pub base: Environment,
    pub object_record: Cell<Option<Gc<ObjectEnvironment>>>,
    pub global_this_value: Cell<Option<Gc<Object>>>,
    pub declarative_record: Cell<Option<Gc<DeclarativeEnvironment>>>,
}

#[repr(C)]
pub struct PrivateEnvironment {
    pub header: CellHeader,
    pub outer: NullableMember<PrivateEnvironment>,
    pub storage: PrivateEnvironmentStorage,
}

#[repr(C)]
pub struct EnvironmentShape {
    pub header: CellHeader,
    /// The interpreter reads the immutable flags in the shared layout directly.
    pub binding_flags: *const u8,
    pub binding_flags_size: u32,
    /// For inline records, the slots that need undefined instead of the default empty value.
    pub inline_undefined_mask: u32,
    pub storage: EnvironmentShapeStorage,
}
