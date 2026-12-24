/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The type encodings of the runtime, as the compiler's `@encode` writes them, for the types that messages answer and
//! that blocks and methods made here are passed.
//!
//! The runtime keeps an encoding with every method and every block that has a signature, and some of their callers
//! read it to know what to pass, so an encoding describes exactly what the C calling convention passes.

use crate::runtime::{ObjcBool, RawId, Sel};

/// A type that the C calling convention passes and returns as the Objective-C type of its encoding.
///
/// # Safety
///
/// `ENCODING` must be the encoding of a C type with the layout of this type. A struct must be `#[repr(C)]`, its
/// encoding must start with `{`, and its fields must be naturally aligned integers, floating point numbers, pointers,
/// or structs of those, so that it is passed and returned as that C struct is.
pub unsafe trait Encode: Copy + 'static {
    const ENCODING: &'static str;
}

macro_rules! encode {
    ($($type:ty => $encoding:literal),* $(,)?) => {
        $(
            // SAFETY: The encoding is that of the C type that has the layout of this type.
            unsafe impl Encode for $type {
                const ENCODING: &'static str = $encoding;
            }
        )*
    };
}

// `long` and `unsigned long`, which `NSInteger` and `NSUInteger` are, are encoded as `long long` when they are 64 bits.
encode!(
    () => "v",
    i8 => "c",
    u8 => "C",
    i16 => "s",
    u16 => "S",
    i32 => "i",
    u32 => "I",
    i64 => "q",
    u64 => "Q",
    isize => "q",
    usize => "Q",
    f32 => "f",
    f64 => "d",
    Sel => ":",
    RawId => "@",
);

// SAFETY: A pointer to a sized type is one machine word, whatever it points to.
unsafe impl<T: 'static> Encode for *const T {
    const ENCODING: &'static str = "^v";
}

// SAFETY: As above.
unsafe impl<T: 'static> Encode for *mut T {
    const ENCODING: &'static str = "^v";
}

/// A `BOOL` that a block or a method is passed, which is a `signed char` on Intel and a `bool` on Apple silicon, and is
/// encoded as either.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct Bool(ObjcBool);

impl Bool {
    pub const YES: Self = Self(1);
    pub const NO: Self = Self(0);

    pub fn is_yes(self) -> bool {
        self.0 != 0
    }
}

impl From<bool> for Bool {
    fn from(value: bool) -> Self {
        Self(ObjcBool::from(value))
    }
}

// SAFETY: The byte is passed as the `BOOL` of each architecture, which is encoded as such.
unsafe impl Encode for Bool {
    const ENCODING: &'static str = if cfg!(target_arch = "x86_64") { "c" } else { "B" };
}
