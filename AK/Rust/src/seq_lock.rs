/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::tearable_atomic::{Tearable, TearableAtomic};
use std::sync::atomic::{AtomicU64, Ordering, fence};

// A sequence lock: a single writer publishes data that multiple readers can snapshot without blocking other readers
// and the writer. Reads are guaranteed to be tear-free, but may fail to read if a write doesn't complete before a
// certain number of retries.
//
// The value is accessed through TearableAtomic, so reads racing a write are defined behavior and discarded by the
// version check rather than relying on implementation-specific handling of racing plain accesses.
#[repr(C)]
pub struct SeqLock<T: Tearable> {
    version: AtomicU64,
    value: TearableAtomic<T>,
}

impl<T: Tearable> SeqLock<T> {
    pub const MAX_READ_RETRIES: usize = 32;

    pub const fn new(value: T) -> Self {
        Self {
            version: AtomicU64::new(0),
            value: TearableAtomic::new(value),
        }
    }

    pub fn write(&self, callback: impl FnOnce(&TearableAtomic<T>)) {
        let version = self.version.load(Ordering::Relaxed);
        self.version.store(version.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::SeqCst);
        callback(&self.value);
        self.version.store(version.wrapping_add(2), Ordering::Release);
    }

    pub fn store(&self, value: T) {
        self.write(|slot| slot.store_relaxed(value));
    }

    // Returns an empty Optional if a stable snapshot could not be captured within MAX_READ_RETRIES.
    pub fn read(&self) -> Option<T> {
        for _ in 0..Self::MAX_READ_RETRIES {
            let version_before = self.version.load(Ordering::Acquire);
            if !version_before.is_multiple_of(2) {
                continue;
            }

            let copy = self.value.load_relaxed();

            fence(Ordering::Acquire);
            let version_after = self.version.load(Ordering::Relaxed);
            if version_before == version_after {
                return Some(copy);
            }
        }
        None
    }

    // Reads without the sequence protocol; only safe on the writer thread.
    pub fn weak_read(&self) -> T {
        self.value.load_relaxed()
    }
}

impl<T: Tearable + Default> Default for SeqLock<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    #[repr(C)]
    struct Pair {
        first: u64,
        second: u64,
    }

    // SAFETY: Two words have no padding, and every bit pattern is valid for each.
    unsafe impl Tearable for Pair {}

    #[test]
    fn a_stored_value_is_read_back() {
        let lock = SeqLock::<Pair>::default();
        assert_eq!(lock.read(), Some(Pair::default()));
        lock.store(Pair { first: 1, second: 2 });
        assert_eq!(lock.read(), Some(Pair { first: 1, second: 2 }));
        assert_eq!(lock.weak_read(), Pair { first: 1, second: 2 });
    }

    #[test]
    fn a_write_in_progress_is_not_read() {
        let lock = SeqLock::<Pair>::default();
        lock.store(Pair { first: 1, second: 2 });
        lock.write(|slot| {
            slot.store_relaxed(Pair { first: 3, second: 4 });
            assert_eq!(lock.read(), None);
        });
        assert_eq!(lock.read(), Some(Pair { first: 3, second: 4 }));
    }

    #[test]
    fn the_version_comes_before_the_value() {
        assert_eq!(size_of::<SeqLock<Pair>>(), 24);
        assert_eq!(align_of::<SeqLock<Pair>>(), 8);
        assert_eq!(std::mem::offset_of!(SeqLock<Pair>, value), 8);
    }
}
