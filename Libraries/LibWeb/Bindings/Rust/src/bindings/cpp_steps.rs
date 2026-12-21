/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slots through which the generated Rust bindings of a [RustBindings] member hand the IDL values of its arguments
//! to its C++ steps, and the sequences and unions that those steps return, see
//! Meta/Generators/libweb_bindings/rust_cpp_steps.py.

use core::ffi::c_void;
use core::ops::{Deref, DerefMut};

/// How many slots a SlotBuffer holds before it moves them to the heap.
const INLINE_SLOTS: usize = 64;

/// The slots of the arguments of a member, followed by the slots of the elements of the sequences among them whose
/// elements are not one word that C++ can read where the bindings hold them. The slot of such a sequence holds the
/// index of the slots of its first element. Short sequences fit inline, so that a call with them allocates nothing.
#[expect(
    clippy::large_enum_variant,
    reason = "the buffer lives on the stack for one call, and the inline slots are what spare it an allocation"
)]
pub(crate) enum SlotBuffer {
    Inline { slots: [u64; INLINE_SLOTS], length: usize },
    Heap(Vec<u64>),
}

impl SlotBuffer {
    /// A buffer of the given number of zero slots.
    #[inline(always)]
    pub(crate) fn new(length: usize) -> Self {
        if length <= INLINE_SLOTS {
            Self::Inline {
                slots: [0; INLINE_SLOTS],
                length,
            }
        } else {
            Self::Heap(vec![0; length])
        }
    }

    /// Adds the given number of zero slots at the end, and returns the index of the first.
    pub(crate) fn append(&mut self, count: usize) -> usize {
        match self {
            Self::Inline { slots, length } => {
                let start = *length;
                if start + count <= INLINE_SLOTS {
                    *length += count;
                    return start;
                }
                let mut heap = Vec::with_capacity(start + count);
                heap.extend_from_slice(&slots[..start]);
                heap.resize(start + count, 0);
                *self = Self::Heap(heap);
                start
            }
            Self::Heap(slots) => {
                let start = slots.len();
                slots.resize(start + count, 0);
                start
            }
        }
    }
}

impl Deref for SlotBuffer {
    type Target = [u64];

    #[inline(always)]
    fn deref(&self) -> &[u64] {
        match self {
            Self::Inline { slots, length } => &slots[..*length],
            Self::Heap(slots) => slots,
        }
    }
}

impl DerefMut for SlotBuffer {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [u64] {
        match self {
            Self::Inline { slots, length } => &mut slots[..*length],
            Self::Heap(slots) => slots,
        }
    }
}

/// The words of the elements of a sequence that the C++ steps of a [RustBindings] member return, or the index of the
/// member type and the word of the value of a union that they return, which they write into a buffer that these
/// bindings create, see web_bindings_create_cpp_steps_sequence(), and whose ownership they hand back as the word of the
/// result.
pub(crate) struct CppStepsSequence(Vec<u64>);

/// Creates the sequence of `length` zero words that the C++ steps of a member fill with the words of the elements of the
/// sequence that they return, writes where the words start to `words`, and returns the sequence, which the C++ steps
/// hand back as the word of their result, see Bindings::cpp_steps_sequence_word() in LibWeb/Bindings/RustInterface.h.
///
/// # Safety
///
/// `words` must be valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_bindings_create_cpp_steps_sequence(length: usize, words: *mut *mut u64) -> *mut c_void {
    let mut sequence = Box::new(CppStepsSequence(vec![0; length]));
    // SAFETY: Guaranteed by the caller.
    unsafe { *words = sequence.0.as_mut_ptr() };
    Box::into_raw(sequence).cast()
}

impl CppStepsSequence {
    /// Takes back the sequence that the C++ steps handed back as the word of their result.
    ///
    /// # Safety
    ///
    /// `sequence` must be a sequence from web_bindings_create_cpp_steps_sequence(), whose ownership the caller takes.
    pub(crate) unsafe fn take(sequence: *mut c_void) -> Vec<u64> {
        // SAFETY: Guaranteed by the caller.
        unsafe { Box::from_raw(sequence.cast::<CppStepsSequence>()) }.0
    }
}
