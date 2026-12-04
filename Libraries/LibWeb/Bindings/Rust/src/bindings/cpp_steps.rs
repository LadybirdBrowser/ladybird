/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The slots through which the generated Rust bindings of a [RustBindings] member hand the IDL values of its arguments
//! to its C++ steps, see Meta/Generators/libweb_bindings/rust_cpp_steps.py.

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
