/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The description of a member of a host interface (an operation, or the getter or the setter of an attribute) whose
//! steps after the check of the this value the embedder runs through an entry.
//!
//! The entry takes the VM and the wrapper the member runs on. It reads the arguments as the native function would,
//! runs the rest of the steps and returns their completion as a RawNativeFunctionResult, which its caller hands on as
//! it is.
//!
//! The contract of an entry, which makes it an unsafe function: the wrapper must have passed the receiver check that
//! `HostMember::receiver` describes, and the entry must run in the execution context of the member's native
//! function, so that the current realm is the realm of that function. The entry finds what the member runs on in the
//! wrapper without checking it again.

use crate::direct_getter::ClassIdRange;

/// What kind of member it is, which says which security check type its receiver check names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMemberKind {
    Operation,
    Getter,
    Setter,
}

/// The receiver check of a member. A nullish this value stands for the global object of the current realm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostReceiver {
    /// The wrapper's host class is this one or derives from it.
    HostClass(HostAddress),
    /// The wrapper wraps a DOM node whose class id is one of the ids.
    Node(NodeClassIds),
}

/// The class ids first..=first + span, which the class id at `offset` in the implementation of a wrapper is checked
/// against with one subtraction and one unsigned comparison, see contains().
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeClassIds {
    pub offset: u32,
    pub first: u16,
    pub span: u16,
}

impl NodeClassIds {
    /// The ids of a range, as `DirectGetterClass::ids` describes it.
    pub const fn new(range: ClassIdRange) -> Self {
        Self {
            offset: range.offset,
            first: range.first,
            span: range.last.wrapping_sub(range.first),
        }
    }

    /// Whether the id is one of the ids. The subtraction wraps for an id below the first, so that one comparison
    /// tells both bounds.
    #[inline(always)]
    pub fn contains(self, id: u16) -> bool {
        id.wrapping_sub(self.first) <= self.span
    }
}

/// The address of a function or of a host class.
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

// SAFETY: A HostAddress is the address of a function or of a static, which nothing reads or writes through it.
unsafe impl Sync for HostAddress {}

// SAFETY: See above.
unsafe impl Send for HostAddress {}

/// A member of a host interface with an entry. Only new() makes one, which vouches for it: the interpreter and the JIT
/// call its entry with any this value that passes its receiver check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostMember {
    native: HostAddress,
    entry: HostAddress,
    receiver: HostReceiver,
    kind: HostMemberKind,
    interface_name: &'static str,
    identifier: &'static str,
}

impl HostMember {
    /// The member whose native function is `native`, whose entry is `entry` and whose receiver check is `receiver`.
    ///
    /// # Safety
    ///
    /// - `entry` is the address of an `unsafe extern "C" fn(&Vm, Gc<Object>) -> RawNativeFunctionResult`
    ///   with the contract of the module documentation, which lives as long as the program.
    /// - A wrapper that passes the check that `receiver` describes is all the entry needs of the wrapper it runs on.
    /// - `native` is the address of the raw native function of the member, which runs the receiver check and then the
    ///   rest of the member's steps through `entry`, so that calling the entry for a this value that passes the check
    ///   does what calling the native function does.
    pub const unsafe fn new(
        native: HostAddress,
        entry: HostAddress,
        receiver: HostReceiver,
        kind: HostMemberKind,
        interface_name: &'static str,
        identifier: &'static str,
    ) -> Self {
        Self {
            native,
            entry,
            receiver,
            kind,
            interface_name,
            identifier,
        }
    }

    /// The native function that the interface prototype object holds for the member.
    #[inline(always)]
    pub fn native(&self) -> HostAddress {
        self.native
    }

    /// The entry, see new().
    #[inline(always)]
    pub fn entry(&self) -> HostAddress {
        self.entry
    }

    #[inline(always)]
    pub fn receiver(&self) -> HostReceiver {
        self.receiver
    }

    #[inline(always)]
    pub fn kind(&self) -> HostMemberKind {
        self.kind
    }

    /// The name of the interface, which the errors of the receiver check name.
    #[inline(always)]
    pub fn interface_name(&self) -> &'static str {
        self.interface_name
    }

    /// The identifier of the member, which the errors of the receiver check name.
    #[inline(always)]
    pub fn identifier(&self) -> &'static str {
        self.identifier
    }
}
