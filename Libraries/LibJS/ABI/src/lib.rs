/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Values that bytecode, the interpreter, the runtime and LibJS's C++ API have to agree on. Where a header of LibJS or
//! LibGC has the same definition, the documentation names it.

#![no_std]

pub mod direct_getter;
pub mod feedback;
pub mod helper_call;
pub mod host_member;
pub mod locations;

/// The tag added to a symbol's address in a PropertyKey (see runtime::property_key).
pub const PROPERTY_KEY_SYMBOL_FLAG: usize = 2;

/// How the JIT and runtime find the same slots in the VM's keyed caches.
pub mod keyed_property_cache {
    pub const INDEX_BITS: u32 = 11;
    pub const ENTRY_COUNT: usize = 1 << INDEX_BITS;

    // Use the high bits of a multiplicative hash (xxHash's PRIME32_4).
    pub const MULTIPLIER: u32 = 0x27d4_eb2f;

    // Short strings store up to seven characters inline. XOR would cancel
    // repeated bytes four characters apart.
    pub const fn fold_name(name: u64) -> u32 {
        (name as u32).wrapping_add((name >> 32) as u32)
    }

    pub const fn indices(shape: u64, name: u64) -> [usize; 2] {
        const fn index(hash: u32) -> usize {
            (hash.wrapping_mul(MULTIPLIER) >> (32 - INDEX_BITS)) as usize
        }

        // Mix in the shape before adding the low bits for the second probe.
        // Names whose halves add up to the same value can then use different slots.
        let shape = shape as u32;
        let high = shape.wrapping_add((name >> 32) as u32);
        [
            index(shape ^ fold_name(name)),
            index(high.wrapping_mul(MULTIPLIER).wrapping_add(name as u32)),
        ]
    }
}

/// The NaN-boxed encoding of a JS::Value, from LibGC/NanBoxedValue.h and LibJS/Runtime/Value.h.
pub mod value {
    pub const CANON_NAN_BITS: u64 = 0x7FF8_0000_0000_0000;
    pub const POSITIVE_INFINITY_BITS: u64 = 0x7FF0_0000_0000_0000;
    pub const NEGATIVE_INFINITY_BITS: u64 = 0xFFF0_0000_0000_0000;
    pub const NEGATIVE_ZERO_BITS: u64 = 1 << 63;

    pub const TAG_SHIFT: u64 = 48;
    pub const TAG_EXTRACTION: u64 = 0xFFFF_0000_0000_0000;
    pub const BASE_TAG: u64 = 0x7FF8;
    pub const IS_CELL_BIT: u64 = 0x8000 | BASE_TAG;
    pub const IS_CELL_PATTERN: u64 = 0xFFF8;
    pub const SHIFTED_IS_CELL_PATTERN: u64 = IS_CELL_PATTERN << TAG_SHIFT;

    pub const OBJECT_TAG: u64 = 0b001 | IS_CELL_BIT;
    pub const STRING_TAG: u64 = 0b010 | IS_CELL_BIT;
    pub const SYMBOL_TAG: u64 = 0b011 | IS_CELL_BIT;
    pub const ACCESSOR_TAG: u64 = 0b100 | IS_CELL_BIT;
    pub const BIGINT_TAG: u64 = 0b101 | IS_CELL_BIT;

    pub const BOOLEAN_TAG: u64 = 0b001 | BASE_TAG;
    pub const INT32_TAG: u64 = 0b010 | BASE_TAG;
    pub const EMPTY_TAG: u64 = 0b011 | BASE_TAG;
    pub const UNDEFINED_TAG: u64 = 0b110 | BASE_TAG;
    pub const NULL_TAG: u64 = 0b111 | BASE_TAG;

    pub const IS_NULLISH_EXTRACT_PATTERN: u64 = 0xFFFE;
    pub const IS_NULLISH_PATTERN: u64 = 0x7FFE;

    pub const SHIFTED_BOOLEAN_TAG: u64 = BOOLEAN_TAG << TAG_SHIFT;
    pub const SHIFTED_INT32_TAG: u64 = INT32_TAG << TAG_SHIFT;

    pub const EMPTY_VALUE: u64 = EMPTY_TAG << TAG_SHIFT;
    pub const UNDEFINED_VALUE: u64 = UNDEFINED_TAG << TAG_SHIFT;
    pub const NULL_VALUE: u64 = NULL_TAG << TAG_SHIFT;
    pub const FALSE_VALUE: u64 = SHIFTED_BOOLEAN_TAG;
    pub const TRUE_VALUE: u64 = SHIFTED_BOOLEAN_TAG | 1;
}

/// Set in the return pc (`ExecutionContext::caller_return_pc`) of the frame of a callee that a call in an inlined
/// callee made without the frames of the inlined calls it is in (see `libjs_jit::code::SiteKind::Call`): the other bits
/// are the index of the call's site in the code of the caller frame, which runs the compiled function. The frame's
/// destination (`ExecutionContext::caller_dst_raw`) is then the low half of the JIT frame's frame pointer, from which
/// the site's stack slots are, while the call runs.
pub const INLINED_CALL_SITE_BIT: u32 = 1 << 31;

/// Number values whose meaning the runtime's builtins and the JIT's inline versions of them share.
pub mod number {
    /// 2^53 - 1, `Number.MAX_SAFE_INTEGER`: the largest magnitude that `Number.isSafeInteger` accepts.
    pub const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
}
/// What `Atomics` tells about the target, for the JIT's inline versions of its builtins.
/// What `Atomics` tells about the target, which its builtins and the JIT's inline versions of them share.
pub mod atomics {
    /// The sizes in bytes for which `Atomics.isLockFree` returns true, as a mask with bit `n` set for size `n`, for
    /// compiled code. The builtin decides them from the same targets.
    pub const LOCK_FREE_SIZES: u32 = ((cfg!(target_has_atomic = "8") as u32) << 1)
        | ((cfg!(target_has_atomic = "16") as u32) << 2)
        | (1 << 4)
        | ((cfg!(target_has_atomic = "64") as u32) << 8);
}

/// The reserved registers at the start of every frame.
pub mod register {
    pub const ACCUMULATOR: u32 = 0;
    pub const EXCEPTION: u32 = 1;
    pub const THIS_VALUE: u32 = 2;
    pub const RETURN_VALUE: u32 = 3;
    pub const SAVED_LEXICAL_ENVIRONMENT: u32 = 4;
    pub const RESERVED_REGISTER_COUNT: u32 = 5;
}

macro_rules! define_builtins {
    ($($name:ident,)*) => {
        /// Builtin functions that the runtime and the JIT recognize, which their function objects record.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub enum Builtin {
            $($name,)*
        }

        impl Builtin {
            pub const ALL: &[Builtin] = &[$(Builtin::$name,)*];

            pub fn from_u8(value: u8) -> Option<Builtin> {
                Builtin::ALL.get(usize::from(value)).copied()
            }
        }
    };
}

define_builtins! {
    MathAbs,
    MathLog,
    MathPow,
    MathExp,
    MathCeil,
    MathFloor,
    MathImul,
    MathRandom,
    MathRound,
    MathSqrt,
    MathSin,
    MathCos,
    MathTan,
    MathAcos,
    MathAcosh,
    MathAsin,
    MathAsinh,
    MathAtan,
    MathAtanh,
    MathAtan2,
    MathCbrt,
    MathCosh,
    MathExpm1,
    MathLog1p,
    MathLog10,
    MathLog2,
    MathSinh,
    MathTanh,
    MathTrunc,
    MathSign,
    MathClz32,
    MathFround,
    MathF16round,
    MathHypot,
    RegExpPrototypeExec,
    RegExpPrototypeReplace,
    RegExpPrototypeSplit,
    OrdinaryHasInstance,
    ArrayIteratorPrototypeNext,
    GeneratorPrototypeNext,
    IteratorHelperPrototypeNext,
    MapIteratorPrototypeNext,
    SetIteratorPrototypeNext,
    StringIteratorPrototypeNext,
    NumberPrototypeToString,
    StringFromCharCode,
    StringFromCodePoint,
    StringPrototypeCharCodeAt,
    StringPrototypeCharAt,
    StringPrototypeCodePointAt,
    StringPrototypeAt,
    DataViewPrototypeGetBigInt64,
    DataViewPrototypeGetBigUint64,
    DataViewPrototypeGetFloat16,
    DataViewPrototypeGetFloat32,
    DataViewPrototypeGetFloat64,
    DataViewPrototypeGetInt8,
    DataViewPrototypeGetInt16,
    DataViewPrototypeGetInt32,
    DataViewPrototypeGetUint8,
    DataViewPrototypeGetUint16,
    DataViewPrototypeGetUint32,
    DataViewPrototypeSetBigInt64,
    DataViewPrototypeSetBigUint64,
    DataViewPrototypeSetFloat16,
    DataViewPrototypeSetFloat32,
    DataViewPrototypeSetFloat64,
    DataViewPrototypeSetInt8,
    DataViewPrototypeSetInt16,
    DataViewPrototypeSetInt32,
    DataViewPrototypeSetUint8,
    DataViewPrototypeSetUint16,
    DataViewPrototypeSetUint32,
    ArrayPrototypeAt,
    AtomicsAdd,
    AtomicsAnd,
    AtomicsCompareExchange,
    AtomicsExchange,
    AtomicsIsLockFree,
    AtomicsLoad,
    AtomicsOr,
    AtomicsPause,
    AtomicsStore,
    AtomicsSub,
    AtomicsXor,
}

/// Which parts of an indexed property an iterator returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PropertyKind {
    Key,
    Value,
    KeyAndValue,
}

/// How a property is being set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum PutKind {
    Normal,
    Getter,
    Setter,
    Prototype,
    /// Always sets an own property, never calls a setter.
    Own,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ArgumentsKind {
    Mapped,
    Unmapped,
}

/// From LibJS/Runtime/Iterator.h.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum IteratorHint {
    Sync,
    Async,
}

/// How a GetIterator instruction obtains its iterator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GetIteratorMode {
    Sync,
    SyncAllowFastArray,
    Async,
    /// GetIteratorDirect, for builtins that already have the iterator.
    Direct,
}

/// Which bytecode suspended a frame, and thus how to interpret the value it returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SuspendKind {
    Yield,
    /// A yield* forwarding the delegated iterator's result object.
    YieldIteratorResult,
    Await,
}

/// Completion::Type from LibJS/Runtime/Completion.h.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum CompletionType {
    Empty,
    Normal,
    Break,
    Continue,
    Return,
    Throw,
}

/// The kind of an element of a ClassBlueprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ClassElementKind {
    Method,
    Getter,
    Setter,
    Field,
    StaticInitializer,
}
