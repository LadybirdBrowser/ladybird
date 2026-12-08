/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

// An implementor has no padding bytes, and every bit pattern of its bytes is a valid value of it.
#[allow(clippy::missing_safety_doc)]
pub unsafe trait Tearable: Copy {}

// Storage for a trivially-copyable value that is read and written through word-sized atomic accesses, so that
// concurrent loads and stores of the same value are not data races. The value can still tear on word boundaries, so
// data coherence is up to the caller to guarantee.
#[repr(C)]
pub struct TearableAtomic<T: Tearable> {
    alignment: [u64; 0],
    storage: UnsafeCell<T>,
}

// SAFETY: The storage is only accessed through atomic loads and stores.
unsafe impl<T: Tearable> Sync for TearableAtomic<T> {}

impl<T: Tearable> TearableAtomic<T> {
    const WORD_COUNT: usize = size_of::<T>() / size_of::<u64>();

    pub const fn new(value: T) -> Self {
        Self {
            alignment: [],
            storage: UnsafeCell::new(value),
        }
    }

    pub fn load_relaxed(&self) -> T {
        let mut value = MaybeUninit::<T>::uninit();
        let bytes = value.as_mut_ptr().cast::<u8>();
        let storage = self.storage.get().cast::<u8>();
        let mut offset = 0;
        for _ in 0..Self::WORD_COUNT {
            // SAFETY: The storage is aligned for a u64, and the word at the offset is within it.
            let word = unsafe { AtomicU64::from_ptr(storage.add(offset).cast::<u64>()) }.load(Ordering::Relaxed);
            // SAFETY: The word at the offset is within the value's bytes.
            unsafe { bytes.add(offset).cast::<u64>().write_unaligned(word) };
            offset = offset.wrapping_add(size_of::<u64>());
        }
        while offset < size_of::<T>() {
            // SAFETY: The byte at the offset is within the storage.
            let byte = unsafe { AtomicU8::from_ptr(storage.add(offset)) }.load(Ordering::Relaxed);
            // SAFETY: The byte at the offset is within the value's bytes.
            unsafe { bytes.add(offset).write(byte) };
            offset = offset.wrapping_add(1);
        }
        // SAFETY: Every byte of the value was written, and every bit pattern is a valid value.
        unsafe { value.assume_init() }
    }

    pub fn store_relaxed(&self, value: T) {
        let bytes = (&raw const value).cast::<u8>();
        let storage = self.storage.get().cast::<u8>();
        let mut offset = 0;
        for _ in 0..Self::WORD_COUNT {
            // SAFETY: The word at the offset is within the value's bytes, none of which are padding.
            let word = unsafe { bytes.add(offset).cast::<u64>().read_unaligned() };
            // SAFETY: The storage is aligned for a u64, and the word at the offset is within it.
            unsafe { AtomicU64::from_ptr(storage.add(offset).cast::<u64>()) }.store(word, Ordering::Relaxed);
            offset = offset.wrapping_add(size_of::<u64>());
        }
        while offset < size_of::<T>() {
            // SAFETY: The byte at the offset is within the value's bytes, none of which are padding.
            let byte = unsafe { bytes.add(offset).read() };
            // SAFETY: The byte at the offset is within the storage.
            unsafe { AtomicU8::from_ptr(storage.add(offset)) }.store(byte, Ordering::Relaxed);
            offset = offset.wrapping_add(1);
        }
    }
}

impl<T: Tearable + Default> Default for TearableAtomic<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    #[repr(C)]
    struct WordsAndBytes {
        first: u64,
        second: u64,
        third: u32,
        fourth: u16,
        fifth: u8,
        sixth: u8,
    }

    // SAFETY: The fields leave no padding, and every bit pattern is valid for each.
    unsafe impl Tearable for WordsAndBytes {}

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    #[repr(C)]
    struct OddSized {
        bytes: [u8; 11],
    }

    // SAFETY: An array of bytes has no padding, and every bit pattern is valid.
    unsafe impl Tearable for OddSized {}

    #[test]
    fn values_are_stored_and_loaded_whole() {
        let value = WordsAndBytes {
            first: 0x0102_0304_0506_0708,
            second: u64::MAX,
            third: 0x0a0b_0c0d,
            fourth: 0x0e0f,
            fifth: 0x10,
            sixth: 0x11,
        };
        let atomic = TearableAtomic::<WordsAndBytes>::default();
        assert_eq!(atomic.load_relaxed(), WordsAndBytes::default());
        atomic.store_relaxed(value);
        assert_eq!(atomic.load_relaxed(), value);

        let odd = OddSized {
            bytes: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        };
        let atomic = TearableAtomic::new(OddSized::default());
        atomic.store_relaxed(odd);
        assert_eq!(atomic.load_relaxed(), odd);
    }

    #[test]
    fn storage_is_laid_out_as_the_value_aligned_for_a_word() {
        assert_eq!(size_of::<TearableAtomic<WordsAndBytes>>(), 24);
        assert_eq!(align_of::<TearableAtomic<WordsAndBytes>>(), 8);
        assert_eq!(size_of::<TearableAtomic<OddSized>>(), 16);
        assert_eq!(align_of::<TearableAtomic<OddSized>>(), 8);
    }
}
