/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How JIT code calls a builtin through its runtime helper: what the helper takes and returns, and what it reads
//! and writes.

use crate::locations::Locations;
use crate::value;

/// A `this` value or argument of a builtin whose runtime helper JIT code
/// calls (see `HelperCall`), which the code checks to be of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperOperand {
    /// Any value, which the helper checks itself.
    Value,
    /// Any value like `Value`, or the empty value where the call passes no
    /// such argument.
    OptionalValue,
    /// A string, as a tagged value.
    String,
    /// A value that is not an object, as a tagged value. Objects take the
    /// slow path without a call of the helper.
    Primitive,
    /// An object with packed indexed storage or none, and nothing that
    /// interferes with indexed access (`ElementsKind::Packed`), as a tagged
    /// value. Other values take the slow path without a call of the helper.
    PackedElements,
    /// Like `PackedElements`, an array whose shape has the realm's
    /// `%Array.prototype%` as its prototype and no named properties, so that
    /// it has no own constructor, as a tagged value. Other values take the
    /// slow path without a call of the helper.
    PackedArrayWithoutNamedProperties,
    /// An int32, as a `Repr::Int32`. Calls that pass no such argument pass
    /// `absent` instead, which the builtin treats the same, or else go to
    /// the slow path if there is none.
    Int32 { absent: Option<i32> },
    /// The arguments from this one on, as many as the call passes (maybe
    /// none), as tagged values. JIT code puts them on the native stack,
    /// where the garbage collector sees them, and passes their address and
    /// their count (a u32) in place of this operand. Only the last operand
    /// may be one.
    Values,
}

/// What the runtime helper of a builtin returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelperResult {
    /// An int32, in the low 32 bits.
    Int32,
    /// 0 or 1.
    Bool,
    /// A tagged string.
    String,
    /// A tagged value, or the empty value where the helper declined,
    /// having done nothing observable: the slow path makes the call then.
    Value,
    /// A tagged value that the helper looked up without making a cell or
    /// writing anything, like `Map.prototype.get`, or the empty value where
    /// it declined, which it only does for calls the builtin throws for,
    /// and for rare ones whose steps it does not take, like
    /// `Object.getPrototypeOf` of a primitive or a proxy.
    /// The code exits there instead of running the slow path, unless such
    /// an exit happened before, so that no call of other code keeps the
    /// lookup in its loop.
    Lookup,
    /// A lookup of an entry of a keyed collection: its tagged value, the
    /// empty value where the collection has no such entry, or
    /// `NO_COLLECTION` where the helper declined, where the code exits as
    /// for `Lookup`.
    Entry,
}

/// What helpers of the result `HelperResult::Entry` return where the
/// receiver is no collection of their kind. No value has these bits, which
/// have the tag of the empty value.
pub const NO_COLLECTION: u64 = value::EMPTY_VALUE | 1;

/// How JIT code calls a builtin through its runtime helper, without a
/// native frame, for operands of the kinds it checks: `u64 helper(VM*,
/// receiver, arguments...)`, which runs no code, reads and writes only the
/// locations listed, may allocate, and runs in the realm of the calling
/// code, so only calls of the builtin of that realm use it. A helper that
/// writes `SHAPES` moves objects off their shapes, which may invalidate the
/// calling code (see `Dependency::StableShape`). Arguments past those
/// listed are ignored, unless `extra_arguments_are_observable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelperCall {
    pub receiver: HelperOperand,
    pub arguments: &'static [HelperOperand],
    pub result: HelperResult,
    pub reads: Locations,
    pub writes: Locations,
    /// The builtin uses arguments past those the helper takes, like the arrays after the first of
    /// `Array.prototype.concat`, the properties of `Object.create`, the sources after the first of `Object.assign`,
    /// the items after the first of `Array.prototype.unshift`, or locales and options. Calls that pass them do not
    /// use the helper.
    pub extra_arguments_are_observable: bool,
    /// The helper declines for whole kinds of arguments, like a proxy, a source with an accessor, a target with a
    /// setter, an array or a promise of a subclass, or a promise with own properties, for which a slow path costs
    /// more than a native call.
    pub declines_for_whole_kinds: bool,
    /// The builtin looks at the scripts and realms of the frames on the stack, through the host hooks that make the
    /// job callbacks of promise reactions and queue their jobs. NB: The stack has no frames for the calls that
    /// compiled code inlined.
    pub reads_stack_frames: bool,
}

impl HelperCall {
    /// The first input that a last operand of `HelperOperand::Values` takes,
    /// if there is one. The inputs are the receiver, then the arguments.
    pub fn values_input(&self) -> Option<usize> {
        (self.arguments.last() == Some(&HelperOperand::Values)).then_some(self.arguments.len())
    }
}
