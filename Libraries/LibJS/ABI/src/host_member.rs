/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The description of a member of a host interface (an operation, or the getter or the setter of an attribute) whose
//! steps the embedder runs through a typed entry. The entry takes the wrapper that passed the receiver check of the
//! member and the arguments converted to their IDL types, and returns the completion of the rest of the steps. The
//! native function of the member checks the receiver, converts the arguments and calls the same entry.

/// How the entry takes an argument, after its conversion to the IDL type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOperand {
    /// An `octet`, as a u8.
    Uint8,
    /// A `short`, as an i16.
    Int16,
    /// An `unsigned short`, as a u16.
    Uint16,
    /// A `long`, as an i32.
    Int32,
    /// An `unsigned long`, as a u32.
    Uint32,
    /// A `float` or an `unrestricted float`, as an f32.
    Float32,
    /// A `double` or an `unrestricted double`, as an f64.
    Float64,
    /// A `boolean`, as a bool.
    Bool,
    /// A `DOMString`, as the one-word owner of its code units, which the entry takes over.
    String,
}

/// What the completion of the entry holds when it is normal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostResult {
    Undefined,
    Value,
}

/// The address of a function: the native function of a member, or its entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostAddress(*const ());

impl HostAddress {
    pub const fn new(address: *const ()) -> Self {
        Self(address)
    }

    pub fn address(self) -> *const () {
        self.0
    }
}

// SAFETY: A HostAddress is the address of a function, which nothing reads or writes through it.
unsafe impl Sync for HostAddress {}

// SAFETY: See above.
unsafe impl Send for HostAddress {}

/// A member of a host interface with a typed entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostMember {
    /// The native function that the interface prototype object holds for the member.
    pub native: HostAddress,
    /// `extern "C" fn(&Vm, Gc<Object>, arguments...) -> RawNativeFunctionResult`, which takes the wrapper and the
    /// arguments as `arguments` says.
    pub entry: HostAddress,
    /// The interface of the member, by its value of Web::Bindings::InterfaceName.
    pub interface: u16,
    pub arguments: &'static [HostOperand],
    pub result: HostResult,
}
