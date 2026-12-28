/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The memory that decoders hold. A budget sets how much of it the decodes for one client may have, and buffers fail
//! the image they are for instead of the process when there is no memory for them.
//!
//! Several decodes can run at once, each on a thread of its own. One that needs more memory than is left waits for the
//! others to free theirs, and fails once none of them can.

use crate::image_decoder::DecodeError;
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libimagedecoderclient_rust::image::IntSize;
use std::cell::RefCell;
use std::ops::{Deref, DerefMut, Range};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const OVER_BUDGET: DecodeError = DecodeError("The image needs more memory than its decoder may use");
const OUT_OF_MEMORY: DecodeError = DecodeError("Could not allocate memory for the image");

/// The decodes that count against a budget.
#[derive(Default)]
struct Decodes {
    running_count: usize,
    /// How many of those that run wait for memory.
    waiting_count: usize,
}

/// How many bytes decoders may hold at once.
pub struct Budget {
    limit: u64,
    used: AtomicU64,
    decodes: Mutex<Decodes>,
    memory_was_freed_or_decode_ended: Condvar,
}

/// A decode that runs on this thread.
#[derive(Clone)]
struct RunningDecode {
    budget: Arc<Budget>,
    waits_for_memory: bool,
    /// How many bytes it holds.
    held: Arc<AtomicU64>,
}

thread_local! {
    static RUNNING_DECODE: RefCell<Option<RunningDecode>> = const { RefCell::new(None) };
}

impl Budget {
    /// The budget of one client of a decoder process, which is a process that shows images along with the one that
    /// draws them for it. It is as much memory as that process may use itself.
    pub fn for_client(physical_memory_bytes: u64) -> Arc<Self> {
        const GIB: u64 = 1024 * 1024 * 1024;
        Self::new(match physical_memory_bytes {
            // The system did not tell.
            0 => 8 * GIB,
            physical_memory_bytes if physical_memory_bytes > 16 * GIB => (16 * GIB).min(physical_memory_bytes / 2),
            physical_memory_bytes => (8 * GIB).min(physical_memory_bytes / 2),
        })
    }

    pub fn new(limit: u64) -> Arc<Self> {
        Arc::new(Self {
            limit,
            used: AtomicU64::new(0),
            decodes: Mutex::new(Decodes::default()),
            memory_was_freed_or_decode_ended: Condvar::new(),
        })
    }

    #[cfg(test)]
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    fn try_charge(&self, byte_count: u64) -> bool {
        let charge = |used: u64| used.checked_add(byte_count).filter(|&used| used <= self.limit);
        self.used
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, charge)
            .is_ok()
    }

    /// Takes the bytes for a decode, which can take waiting for the decodes that run at the same time to leave that
    /// many.
    fn charge(&self, byte_count: u64, decode: &RunningDecode) -> Result<(), DecodeError> {
        let mut decodes = self.decodes.lock().unwrap();
        loop {
            if self.try_charge(byte_count) {
                decode.held.fetch_add(byte_count, Ordering::Relaxed);
                return Ok(());
            }
            let is_too_much = decode
                .held
                .load(Ordering::Relaxed)
                .checked_add(byte_count)
                .is_none_or(|needed| needed > self.limit);
            // A decode that waits frees nothing, so the last one left running fails instead of waiting.
            let is_last_running = decodes.running_count <= decodes.waiting_count + 1;
            if is_too_much || is_last_running || !decode.waits_for_memory {
                return Err(OVER_BUDGET);
            }
            decodes.waiting_count += 1;
            decodes = self.memory_was_freed_or_decode_ended.wait(decodes).unwrap();
            decodes.waiting_count -= 1;
        }
    }

    /// Changes what a waiting decode goes by under the lock, so that none misses the change.
    fn wake_waiting_decodes(&self, change: impl FnOnce(&mut Decodes)) {
        change(&mut self.decodes.lock().unwrap());
        self.memory_was_freed_or_decode_ended.notify_all();
    }

    fn release(&self, byte_count: u64) {
        self.wake_waiting_decodes(|_| {
            self.used.fetch_sub(byte_count, Ordering::Relaxed);
        });
    }

    /// Runs a decode on this thread, which charges the budget for the memory it takes. What outlives the call stays
    /// charged until it is freed. The decode must not block on anything that another decode holds while that one
    /// takes memory, as each would wait for the other.
    pub fn charge_during<R>(self: &Arc<Self>, decode: impl FnOnce() -> R) -> R {
        self.run_decode(true, decode)
    }

    /// As `charge_during()`, for a thread that must not wait for other decodes. A decode that lacks memory fails.
    pub fn charge_without_waiting_during<R>(self: &Arc<Self>, decode: impl FnOnce() -> R) -> R {
        self.run_decode(false, decode)
    }

    fn run_decode<R>(self: &Arc<Self>, waits_for_memory: bool, decode: impl FnOnce() -> R) -> R {
        struct Running {
            budget: Arc<Budget>,
            decode_before: Option<RunningDecode>,
        }
        impl Drop for Running {
            fn drop(&mut self) {
                RUNNING_DECODE.set(self.decode_before.take());
                self.budget.wake_waiting_decodes(|decodes| decodes.running_count -= 1);
            }
        }

        self.wake_waiting_decodes(|decodes| decodes.running_count += 1);
        let running_decode = RunningDecode {
            budget: self.clone(),
            waits_for_memory,
            held: Arc::new(AtomicU64::new(0)),
        };
        let _running = Running {
            budget: self.clone(),
            decode_before: RUNNING_DECODE.replace(Some(running_decode)),
        };
        decode()
    }
}

/// How many bytes the decode on this thread can ever have at once, if it has a limit.
pub fn limit() -> Option<u64> {
    RUNNING_DECODE.with_borrow(|decode| decode.as_ref().map(|decode| decode.budget.limit))
}

/// Whether the decode on this thread can ever have this many bytes at once.
pub fn can_ever_hold(byte_count: u64) -> bool {
    limit().is_none_or(|limit| byte_count <= limit)
}

/// A share of the budget, which it has back once this is dropped.
pub struct Reservation {
    /// The decode that took it, unless there is no budget.
    decode: Option<RunningDecode>,
    byte_count: u64,
}

impl Reservation {
    /// Takes the bytes from the budget that the decode on this thread charges, which can take waiting for other
    /// decodes. A thread that runs none, as outside the decoder process, has no limit.
    pub fn new(byte_count: u64) -> Result<Self, DecodeError> {
        let decode = RUNNING_DECODE.with_borrow(Clone::clone);
        if let Some(decode) = &decode {
            decode.budget.charge(byte_count, decode)?;
        }
        Ok(Self { decode, byte_count })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(decode) = &self.decode {
            decode.held.fetch_sub(self.byte_count, Ordering::Relaxed);
            decode.budget.release(self.byte_count);
        }
    }
}

/// A type of item that a buffer can hold.
///
/// # Safety
/// The type must be one that all zero bytes are a value of, which is `ZERO`, and that a page of memory is aligned for.
pub unsafe trait Zeroable: Copy {
    const ZERO: Self;
}

// SAFETY: Zero is a value of both, and neither needs more alignment than a byte.
unsafe impl Zeroable for u8 {
    const ZERO: Self = 0;
}
unsafe impl Zeroable for [u8; 4] {
    const ZERO: Self = [0; 4];
}

/// From how many bytes on a buffer has memory of its own from the system.
const MAPPED_BYTE_COUNT: usize = 1024 * 1024;

enum Storage<T> {
    Heap(Vec<T>),
    /// Memory from the system, which only backs the pages of it that are written to or read. The allocator would write
    /// zeros to all of the memory that it gives.
    Mapped(WritableSharedMemoryMapping),
}

/// Memory of a size that the image sets, which counts against the budget. It holds zeros at first, and a large buffer
/// only takes up the parts of it that are used.
pub struct Buffer<T> {
    storage: Storage<T>,
    len: usize,
    _reservation: Reservation,
}

impl<T: Zeroable> Buffer<T> {
    pub fn new(len: usize) -> Result<Self, DecodeError> {
        let byte_count = len.checked_mul(size_of::<T>()).ok_or(OUT_OF_MEMORY)?;
        let reservation = Reservation::new(byte_count as u64)?;
        let storage = if byte_count >= MAPPED_BYTE_COUNT {
            let memory = AnonymousBuffer::create(byte_count).map_err(|_| OUT_OF_MEMORY)?;
            Storage::Mapped(memory.map_read_write().map_err(|_| OUT_OF_MEMORY)?)
        } else {
            let mut items = Vec::new();
            items.try_reserve_exact(len).map_err(|_| OUT_OF_MEMORY)?;
            items.resize(len, T::ZERO);
            Storage::Heap(items)
        };
        Ok(Self {
            storage,
            len,
            _reservation: reservation,
        })
    }

    /// A buffer for the pixels of a canvas of the size, which must be one that a bitmap has.
    pub fn for_pixels_of(size: IntSize) -> Result<Self, DecodeError> {
        let byte_count = size
            .byte_count_of_bitmap()
            .ok_or(DecodeError("The image is empty or too large"))?;
        Self::new(byte_count as usize / size_of::<T>())
    }
}

impl<T: Zeroable> Deref for Buffer<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match &self.storage {
            Storage::Heap(items) => items,
            // SAFETY: The mapping has room for the items, which zeros and what was written since are values of, and it
            // lasts as long as this does.
            Storage::Mapped(mapping) => unsafe { ak::slice_from_raw_parts(mapping.as_mut_ptr().cast(), self.len) },
        }
    }
}

impl<T: Zeroable> DerefMut for Buffer<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        match &mut self.storage {
            Storage::Heap(items) => items,
            // SAFETY: As above, and this has the only reference to the memory, which no other process has.
            Storage::Mapped(mapping) => unsafe { ak::slice_from_raw_parts_mut(mapping.as_mut_ptr().cast(), self.len) },
        }
    }
}

/// The rows of a canvas that were written to. The others still hold zeros.
#[derive(Clone, Default)]
pub struct WrittenRows(Range<usize>);

impl WrittenRows {
    pub fn add(&mut self, rows: Range<usize>) {
        if rows.is_empty() {
            return;
        }
        self.0 = if self.0.is_empty() {
            rows
        } else {
            self.0.start.min(rows.start)..self.0.end.max(rows.end)
        };
    }

    /// The range of rows from the first to the last that were written to.
    pub fn range(&self) -> Range<usize> {
        self.0.clone()
    }

    /// The same range in a buffer whose rows have this many items.
    pub fn items(&self, row_len: usize) -> Range<usize> {
        self.0.start * row_len..self.0.end * row_len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn wait_until(condition: impl Fn() -> bool) {
        while !condition() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn waiting_count(budget: &Budget) -> usize {
        budget.decodes.lock().unwrap().waiting_count
    }

    #[test]
    fn a_reservation_is_charged_until_it_is_dropped() {
        let budget = Budget::new(100);
        budget.charge_during(|| {
            let kept = Reservation::new(60).unwrap();
            assert!(Reservation::new(41).is_err());
            assert_eq!(budget.used(), 60);
            drop(Reservation::new(40).unwrap());
            drop(kept);
            assert_eq!(budget.used(), 0);
            assert!(Reservation::new(100).is_ok());
            assert!(can_ever_hold(100));
            assert!(!can_ever_hold(101));
            assert_eq!(limit(), Some(100));
        });
    }

    #[test]
    fn the_budget_of_a_client_follows_physical_memory() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let limits = [
            (4 * GIB, 2 * GIB),
            (16 * GIB, 8 * GIB),
            (18 * GIB, 9 * GIB),
            (32 * GIB, 16 * GIB),
            (64 * GIB, 16 * GIB),
            (0, 8 * GIB),
        ];
        for (physical_memory_bytes, limit) in limits {
            assert_eq!(Budget::for_client(physical_memory_bytes).limit, limit);
        }
    }

    #[test]
    fn a_decode_waits_for_the_memory_that_another_one_frees() {
        let budget = Budget::new(100);
        let (has_memory, memory_is_taken) = channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                budget.charge_during(|| {
                    let reservation = Reservation::new(80).unwrap();
                    has_memory.send(()).unwrap();
                    wait_until(|| waiting_count(&budget) == 1);
                    drop(reservation);
                    let _kept_until_the_end = Reservation::new(40).unwrap();
                });
            });
            memory_is_taken.recv().unwrap();
            budget.charge_during(|| {
                let _first = Reservation::new(60).unwrap();
                let _second = Reservation::new(40).unwrap();
            });
        });
        assert_eq!(budget.used(), 0);
        assert_eq!(budget.decodes.lock().unwrap().running_count, 0);
    }

    #[test]
    fn decodes_that_wait_for_each_other_do_not_all_wait() {
        let budget = Budget::new(100);
        let both_have_memory = std::sync::Barrier::new(2);
        let decode = || {
            budget.charge_during(|| {
                let _held = Reservation::new(40).unwrap();
                both_have_memory.wait();
                let has_more = Reservation::new(50).is_ok();
                if has_more {
                    wait_until(|| budget.decodes.lock().unwrap().running_count == 1);
                }
                has_more
            })
        };
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(decode);
            let second = scope.spawn(decode);
            (first.join().unwrap(), second.join().unwrap())
        });
        assert_ne!(first, second);
        assert_eq!(budget.used(), 0);
        assert_eq!(waiting_count(&budget), 0);
    }

    #[test]
    fn a_decode_does_not_wait_for_what_it_cannot_have() {
        let budget = Budget::new(100);
        let (has_failed, failure_is_known) = channel();
        std::thread::scope(|scope| {
            let other_budget = budget.clone();
            scope.spawn(move || other_budget.charge_during(|| failure_is_known.recv().unwrap()));
            wait_until(|| budget.decodes.lock().unwrap().running_count == 1);

            budget.charge_during(|| {
                let _held = Reservation::new(60).unwrap();
                assert!(Reservation::new(50).is_err());
            });
            let other_decode_holds_memory = budget.charge_during(|| Reservation::new(60).unwrap());
            budget.charge_without_waiting_during(|| assert!(Reservation::new(50).is_err()));
            drop(other_decode_holds_memory);
            has_failed.send(()).unwrap();
        });
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn what_outlives_a_decode_stays_charged() {
        let budget = Budget::new(1024);
        let buffer = budget.charge_during(|| Buffer::<[u8; 4]>::new(100).unwrap());
        assert_eq!(budget.used(), 400);
        assert!(buffer.iter().all(|pixel| *pixel == [0; 4]));
        drop(buffer);
        assert_eq!(budget.used(), 0);
    }

    #[test]
    fn a_large_buffer_holds_what_is_written_to_it() {
        let mut buffer = Buffer::<[u8; 4]>::new(MAPPED_BYTE_COUNT).unwrap();
        assert!(matches!(buffer.storage, Storage::Mapped(_)));
        assert_eq!(buffer.len(), MAPPED_BYTE_COUNT);
        assert!(buffer.iter().all(|pixel| *pixel == [0; 4]));
        buffer[MAPPED_BYTE_COUNT - 1] = [1, 2, 3, 4];
        assert_eq!(buffer.last(), Some(&[1, 2, 3, 4]));
    }

    #[test]
    fn a_thread_without_a_budget_has_no_limit() {
        assert!(Reservation::new(u64::MAX).is_ok());
        assert!(can_ever_hold(u64::MAX));
    }

    #[test]
    fn written_rows_span_what_was_added() {
        let mut rows = WrittenRows::default();
        assert!(rows.range().is_empty());
        rows.add(5..5);
        assert!(rows.range().is_empty());
        rows.add(4..6);
        rows.add(1..2);
        assert_eq!(rows.range(), 1..6);
        assert_eq!(rows.items(10), 10..60);
    }

    #[test]
    fn a_buffer_that_cannot_be_had_fails() {
        assert!(Buffer::<[u8; 4]>::new(usize::MAX / 2).is_err());
        assert!(Buffer::<u8>::new(usize::MAX / 2).is_err());
        let budget = Budget::new(1024);
        budget.charge_during(|| assert!(Buffer::<u8>::new(1025).is_err()));
        let canvas = |width, height| Buffer::<[u8; 4]>::for_pixels_of(IntSize { width, height });
        assert_eq!(canvas(3, 2).unwrap().len(), 6);
        assert!(canvas(60000, 60000).is_err());
        assert!(canvas(0, 1).is_err());
    }
}
