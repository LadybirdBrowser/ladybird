/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Interpreter feedback consumed by the optimizing JIT, as the profiling interpreter records it. Every instruction
//! that collects feedback carries one slot index per feedback kind it records, and each kind has its own array, which
//! `ExecutableFeedbackHead` points the interpreter at.

use core::cell::Cell;

pub use libjs_abi::feedback::{call_feedback_flags, keyed_feedback_bits, value_feedback};

/// Every executable has a tier-up budget that the interpreter counts down: entering the executable costs
/// `FUNCTION_ENTRY` and every loop back edge costs `LOOP_ITERATION`. A threshold of N therefore means N invocations,
/// with every FUNCTION_ENTRY / LOOP_ITERATION loop iterations counting as one more invocation.
pub mod tier_up_costs {
    pub const FUNCTION_ENTRY: i32 = 16;
    pub const LOOP_ITERATION: i32 = 4;
}

/// Where the interpreter finds an executable's feedback arrays, as offsets into the primitive storage cage, which the
/// interpreter masks every address it forms from them into. The executable owns the arrays.
#[repr(C)]
pub struct ExecutableFeedbackHead {
    pub arith: Cell<u64>,
    pub value_buckets: Cell<u64>,
    pub call: Cell<u64>,
    pub keyed: Cell<u64>,
}

impl ExecutableFeedbackHead {
    pub const fn empty() -> Self {
        Self {
            arith: Cell::new(0),
            value_buckets: Cell::new(0),
            call: Cell::new(0),
            keyed: Cell::new(0),
        }
    }
}

/// The callees seen by a call site. The first ones themselves are in the site's `CallCache`: the feedback is in primitive
/// storage, which holds no pointers.
#[repr(C)]
pub struct CallFeedback {
    /// `call_feedback_flags` bits.
    pub flags: Cell<u8>,
    /// How the first callee forwarded the call to another function, a `CallFeedbackForwarding`.
    pub forwarding: Cell<u8>,
    /// The number of arguments the first forwarded call passed.
    pub forwarded_argument_count: Cell<u16>,
    /// The tag of the last value a call returned to the site, like the value buckets of the other instructions, or
    /// `value_feedback::EMPTY_VALUE_BUCKET_TAG`.
    pub value_bucket: Cell<u16>,
    /// The `value_feedback` bits of the values the calls returned, which the value bucket is folded into.
    pub value: Cell<u16>,
}

/// How the first callee of a call site forwarded the call to another function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CallFeedbackForwarding {
    None,
    /// Function.prototype.apply with an array-like argument list.
    Apply,
    /// Function.prototype.call.
    Call,
    /// A bound function.
    Bound,
    /// A builtin written in JavaScript that calls its first argument back, like Array.prototype.forEach.
    Callback,
    /// Reflect.construct with an array-like argument list, constructing an ECMAScript function with itself as the new
    /// target.
    Construct,
}

impl Default for CallFeedback {
    fn default() -> Self {
        Self {
            flags: Cell::new(call_feedback_flags::NONE),
            forwarding: Cell::new(CallFeedbackForwarding::None as u8),
            forwarded_argument_count: Cell::new(0),
            value_bucket: Cell::new(value_feedback::EMPTY_VALUE_BUCKET_TAG),
            value: Cell::new(value_feedback::NONE),
        }
    }
}

/// The keys and receivers seen by a property access. The last key itself is in `ExecutableFeedback::last_keys`: the
/// feedback is in primitive storage, which holds no pointers.
#[repr(C)]
pub struct KeyedFeedback {
    /// `keyed_feedback_bits` bits.
    pub bits: Cell<u32>,
}

impl Default for KeyedFeedback {
    fn default() -> Self {
        Self {
            bits: Cell::new(keyed_feedback_bits::NONE),
        }
    }
}
