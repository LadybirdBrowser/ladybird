/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Thread-local stacks share one array of slots. Their capacities are
//! fixed at compile time. Only the stack lengths change at run time.

use super::{PARTITIONS, Shared, classes, os};
use classes::{BIN_SHARDS, COUNT, RUN_SHARDS, SHARDS};
use core::hint::select_unpredictable;
use core::ptr::null_mut;

// Share the delay across size classes in a domain. A burst of buffer
// frees must not make a recently freed object available for reuse.
pub(super) const DELAY: usize = 16;
const _: () = assert!(DELAY.is_power_of_two() && DELAY <= 256);

#[derive(Clone, Copy)]
struct Delayed {
    p: *mut u8,
    bin: usize,
}

#[repr(C)]
pub(crate) struct Cache {
    // The first bin of this thread's shard.
    shard: usize,
    run_shard: usize,
    shuffle: Shuffle,
    next: [u8; PARTITIONS],
    delayed: [[Delayed; DELAY]; PARTITIONS],
    lengths: [u8; classes::COUNT],
    // The capacity of each stack, or zero before its first use.
    limits: [u8; classes::COUNT],
    // SLOTS entries after this object in the same mapping. Only those of
    // stacks with a limit can be accessed.
    slots: *mut *mut u8,
}

const LENGTH: usize = size_of::<Cache>() + SLOTS * size_of::<*mut u8>();

impl Cache {
    // Returns null if the system is out of memory. A new cache is empty.
    pub(super) fn create() -> *mut Self {
        let base = os::reserve(LENGTH);
        if base.is_null() {
            return null_mut();
        }
        let cache = base.cast::<Self>();
        // SAFETY: The mapping is new, zeroed and large enough. Zero is valid
        // for every field.
        unsafe {
            if !os::commit(base, size_of::<Self>()) {
                os::unmap(base, LENGTH);
                return null_mut();
            }
            (*cache).slots = base.add(size_of::<Self>()).cast();
        }
        cache
    }

    // SAFETY: cache came from create(), and its owner is done with it.
    pub(super) unsafe fn destroy(cache: *mut Self) {
        // SAFETY: The caller keeps the contract.
        unsafe { os::unmap(cache.cast(), LENGTH) };
    }

    // Commit a stack before its first use, as most threads use few of them.
    // Returns whether the stack can be used.
    fn open(&mut self, i: usize) -> bool {
        if self.limits[i] != 0 {
            return true;
        }
        let capacity = (OFFSETS[i + 1] - OFFSETS[i]) as usize;
        // SAFETY: The stack lies inside this cache's mapping.
        let first = unsafe { self.slots.add(OFFSETS[i] as usize) };
        // SAFETY: As above. This thread owns the mapping.
        if !unsafe { os::commit(first.cast(), capacity * size_of::<*mut u8>()) } {
            return false;
        }
        self.limits[i] = capacity as u8;
        true
    }

    // The entries lie outside this object, so a caller may use them along with
    // its other fields. open() made them accessible, and new pages are zeroed.
    fn stack(&self, i: usize) -> *mut [*mut u8] {
        // SAFETY: Every stack lies inside the cache mapping.
        let first = unsafe { self.slots.add(OFFSETS[i] as usize) };
        core::ptr::slice_from_raw_parts_mut(first, self.limits[i] as usize)
    }

    // The first cache, normally the main thread's, has a shard to itself.
    pub(super) const fn nth_shard(n: usize) -> usize {
        match SHARDS - 1 {
            0 => 0,
            _ if n == 0 => 0,
            others => 1 + (n - 1) % others,
        }
    }

    pub(super) fn set_shard(&mut self, shard: usize) {
        self.shard = shard % BIN_SHARDS * COUNT;
        self.run_shard = shard % RUN_SHARDS;
    }

    #[inline]
    pub(super) fn run_shard(&self) -> usize {
        self.run_shard
    }

    #[inline(always)]
    pub(super) fn take(&mut self, i: usize) -> Option<*mut u8> {
        let length = self.lengths[i].checked_sub(1)?;
        self.lengths[i] = length;
        // SAFETY: The stack is in use, and this is its last entry.
        Some(unsafe { *self.slots.add(OFFSETS[i] as usize + length as usize) })
    }

    pub(super) fn refill(&mut self, state: &Shared, i: usize) -> *mut u8 {
        if !self.open(i) {
            return state.take_one(self.shard + i);
        }
        let bin = self.shard + i;
        // Leave room for frees. Ask for at least two slots so even
        // the largest class can shuffle a fresh page.
        let batch = (self.limits[i] as usize / 2).max(2);
        // SAFETY: The stack is open, holds at least two entries and is empty.
        let output = &mut unsafe { &mut *self.stack(i) }[..batch];
        let count = state.bin(bin, |bin, r| bin.take(r, output)).unwrap_or(0);
        if count == 0 {
            return null_mut();
        }
        self.shuffle.within_pages(&mut output[..count], state.page);
        self.lengths[i] = (count - 1) as u8;
        output[count - 1]
    }

    // The stacks hold slots by class. A slot can belong to any shard's bin.
    #[inline]
    pub(super) fn put(&mut self, state: &Shared, p: *mut u8, bin: usize) {
        // A queued slot stays assigned in the central bitmap but has no live mark.
        let domain = classes::index_in_shard(bin) / classes::CLASSES;
        debug_assert_eq!(domain, (p.addr() - state.data.addr()) / state.layout.slab_stride);
        let next = &mut self.next[domain];
        let index = *next as usize % DELAY;
        let oldest = core::mem::replace(&mut self.delayed[domain][index], Delayed { p, bin });
        *next = next.wrapping_add(1);
        if oldest.p.is_null() {
            return;
        }
        let i = classes::index_in_shard(oldest.bin);
        if self.lengths[i] == self.limits[i] {
            return self.make_room_and_push(state, i, oldest);
        }
        // SAFETY: The stack is open and has room for another entry.
        unsafe { self.push(i, oldest.p) };
    }

    // SAFETY: The stack must be open and have room for another entry.
    #[inline(always)]
    unsafe fn push(&mut self, i: usize, p: *mut u8) {
        // SAFETY: The caller keeps the contract.
        unsafe { *self.slots.add(OFFSETS[i] as usize + self.lengths[i] as usize) = p };
        self.lengths[i] += 1;
    }

    // The stack is full or was never used.
    #[inline(never)]
    fn make_room_and_push(&mut self, state: &Shared, i: usize, slot: Delayed) {
        if self.limits[i] != 0 {
            self.drain(state, i);
        } else if !self.open(i) {
            return state.put_one(slot.bin, slot.p);
        }
        // SAFETY: The stack is open and is now not full.
        unsafe { self.push(i, slot.p) };
    }

    // A full stack returns about half of its slots. Keeping the rest means a
    // thread that alternates between freeing and allocating does not go
    // straight back to the bin lock for a refill. Return those at the higher
    // addresses, where the bins want slabs to empty.
    fn drain(&mut self, state: &Shared, i: usize) {
        let length = self.lengths[i] as usize;
        // SAFETY: This thread owns the stack and holds no reference to it.
        let count = move_higher_half_to_front(unsafe { &mut (&mut *self.stack(i))[..length] });
        self.release(state, i, count);
        // SAFETY: This thread owns the stack and holds no reference to it.
        unsafe { &mut *self.stack(i) }.copy_within(count..length, 0);
        self.lengths[i] = (length - count) as u8;
    }

    fn drain_all(&mut self, state: &Shared, i: usize) {
        self.release(state, i, self.lengths[i] as usize);
        self.lengths[i] = 0;
    }

    // Return slots to the bins of their slabs, one lock per shard.
    fn release(&mut self, state: &Shared, i: usize, count: usize) {
        let own_bin = self.shard + i;
        // SAFETY: As above. Nothing below accesses the stack another way.
        let items = &mut unsafe { &mut *self.stack(i) }[..count];
        if BIN_SHARDS == 1 {
            state.bin(own_bin, |bin, r| bin.put(r, items));
            return;
        }
        let mut own = 0;
        for k in 0..count {
            if state.tag(items[k]).index == own_bin {
                items.swap(own, k);
                own += 1;
            }
        }
        if own != 0 {
            state.bin(own_bin, |bin, r| bin.put(r, &items[..own]));
        }
        let mut rest = &mut items[own..];
        while let Some(&first) = rest.first() {
            let bin = state.tag(first).index;
            let mut same = 1;
            for k in 1..rest.len() {
                if state.tag(rest[k]).index == bin {
                    rest.swap(same, k);
                    same += 1;
                }
            }
            state.bin(bin, |b, r| b.put(r, &rest[..same]));
            rest = &mut rest[same..];
        }
    }

    pub(super) fn flush(&mut self, state: &Shared) {
        for saved in self.delayed.as_flattened_mut() {
            if !saved.p.is_null() {
                state.put_one(saved.bin, saved.p);
                saved.p = null_mut();
            }
        }
        for i in 0..classes::COUNT {
            if self.lengths[i] != 0 {
                self.drain_all(state, i);
            }
        }
    }

    pub(super) fn did_fork(&mut self, state: &Shared) {
        self.flush(state);
        self.shuffle.clear();
    }
}

// A stack holds up to 128 pointers and a limited number of bytes in slots.
// Larger stacks take fewer locks, but keep more free memory per thread.
// Every size class has room for a refill and at least one free.
const MAX_REFILL: usize = 64;
const MAX_BYTES: usize = if cfg!(windows) { 8192 } else { 4096 };
const OFFSETS: [u16; classes::COUNT + 1] = {
    let mut offsets = [0; classes::COUNT + 1];
    let mut i = 0;
    while i < classes::COUNT {
        let slots = MAX_BYTES / classes::size(i);
        let capacity = if slots > 2 * MAX_REFILL { 2 * MAX_REFILL } else { slots };
        assert!(capacity >= 2 && capacity <= u8::MAX as usize);
        offsets[i + 1] = offsets[i] + capacity as u16;
        i += 1;
    }
    offsets
};
const SLOTS: usize = OFFSETS[classes::COUNT] as usize;

// Split around the mean of a few entries, which costs less than finding the
// median. Returns the length of the higher part, which is at least a quarter
// of the slots, so that a thread does not drain its stack again right away.
fn move_higher_half_to_front(slots: &mut [*mut u8]) -> usize {
    let length = slots.len();
    // User space addresses have room to add four.
    let sample = |k: usize| slots[k * (length - 1) / 3].addr();
    let pivot = (sample(0) + sample(1) + sample(2) + sample(3)) / 4;
    let mut count = 0;
    // Which part a slot is in is hard to predict, so swap without a branch.
    for k in 0..length {
        let slot = slots[k];
        slots.swap(k, count);
        count += usize::from(slot.addr() >= pivot);
    }
    if count < length.div_ceil(4) {
        // A few far higher addresses pulled the mean up.
        count = length.div_ceil(2);
        slots.select_nth_unstable_by(count - 1, |a, b| b.cmp(a));
    }
    count
}

#[test]
fn draining_returns_higher_addresses() {
    for length in 2..=128_usize {
        for step in [0, 1, 37, 1 << 20] {
            let mut slots: std::vec::Vec<_> = (0..length)
                .map(|k| core::ptr::without_provenance_mut::<u8>(4096 + k * step % 128 * 64))
                .collect();
            if step == 1 << 20 {
                // One slot far above all others must not make drains tiny.
                for (k, slot) in slots.iter_mut().enumerate() {
                    *slot = slot.wrapping_add(k * 64);
                }
                slots[length - 1] = slots[length - 1].wrapping_add(1 << 30);
            }
            let mut expected = slots.clone();
            let count = move_higher_half_to_front(&mut slots);
            assert!(count >= length.div_ceil(4));
            let (higher, lower) = slots.split_at(count);
            assert!(lower.iter().all(|low| higher.iter().all(|high| low < high)));
            expected.sort();
            slots.sort();
            assert_eq!(slots, expected);
        }
    }
}

// Draw a uniform permutation of a refill after releasing the bin lock.
// An empty reservoir, including after fork, fetches fresh OS randomness.
struct Shuffle {
    bytes: [u8; 256],
    left: usize,
}

impl Shuffle {
    fn clear(&mut self) {
        self.bytes.fill(0);
        self.left = 0;
    }

    // Shuffling across pages tends to leave a few long-lived objects
    // pinning each one in the batch, so permute the slots of each page among
    // themselves. The slots arrive grouped by page. How many share one is
    // hard to predict for larger classes, so grow each permutation slot by
    // slot rather than branch on where the page ends.
    fn within_pages(&mut self, batch: &mut [*mut u8], page: usize) {
        let mask = !(page - 1);
        let mut previous = 0;
        let mut first = 0;
        // Keep the position out of memory while the loop writes to the batch.
        let mut left = self.left;
        for i in 0..batch.len() {
            let current = batch[i].addr() & mask;
            first = select_unpredictable(current == previous, first, i);
            previous = current;
            let j = first + self.pick(&mut left, i - first + 1);
            batch.swap(i, j);
        }
        self.left = left;
    }

    // Lemire's method: the high byte of byte * n is uniform once products
    // whose low byte falls in the incomplete group are rejected.
    #[inline(always)]
    fn pick(&mut self, left: &mut usize, n: usize) -> usize {
        loop {
            if *left == 0 {
                os::random(&mut self.bytes);
                *left = self.bytes.len();
            }
            *left -= 1;
            let product = self.bytes[*left % 256] as usize * n;
            let low = product & 0xff;
            if low >= n || low >= 256 % n {
                return product >> 8;
            }
        }
    }
}

#[test]
fn spilling_one_stack_preserves_the_other_bins() {
    use super::Allocator;
    use crate::Domain;

    let heap = Allocator::new();
    let local = heap.local();
    assert!(!local.cache.is_null());
    // Overflow every stack with slots obtained without using this cache.
    for i in 0..classes::COUNT {
        let domain = Domain::ALL[i / classes::CLASSES];
        let count = (OFFSETS[i + 1] - OFFSETS[i]) as usize + DELAY + 1;
        for _ in 0..count {
            let p = heap.allocate(domain, classes::size(i), 8);
            assert!(!p.is_null());
            // SAFETY: This slot is live and belongs to the same heap.
            unsafe { local.free(p) };
        }
    }
    for i in (0..classes::COUNT).rev() {
        let domain = Domain::ALL[i / classes::CLASSES];
        let p = local.allocate(domain, classes::size(i), 8);
        assert!(!p.is_null());
        // SAFETY: The slot is live until the call to free.
        unsafe {
            assert_eq!(local.domain_of(p), domain);
            assert_eq!(local.usable_size(p), classes::size(i));
            local.free(p);
        }
    }
    local.flush();
    heap.collect();
    assert_eq!(heap.statistics().slab_bytes, 0);
}

#[test]
fn a_slot_has_only_one_exact_live_start() {
    use super::Allocator;
    use crate::Domain;

    let heap = Allocator::new();
    let state = heap.state().unwrap();
    let local = heap.local();
    assert!(!local.cache.is_null());
    for i in 0..classes::COUNT {
        let domain = i / classes::CLASSES;
        let size = classes::size(i);
        let p = local.allocate(Domain::ALL[domain], size, 1);
        assert!(!p.is_null());
        let tag = state.tag(p);
        assert_eq!(tag.index, i);
        // Exercise the metadata check directly. None of these interior
        // addresses can be allowed into a cache or change a live bit.
        unsafe {
            for offset in 1..size {
                let q = p.add(offset);
                assert!(!state.tag(q).try_release(state.data, q));
            }
            tag.check(state.data, p);
            local.free(p);
            assert!(!tag.try_release(state.data, p));
            // Check the actual reuse queue, independently of the tag encoding.
            let queued = (*local.cache).delayed[domain].iter().any(|slot| slot.p == p);
            assert!(queued);
            local.flush();
            heap.collect();
            assert!(!tag.try_release(state.data, p));
            assert_eq!(tag.index, state.tag(p).index);
        }
    }
}

#[test]
fn shuffling_permutes_the_slots_of_each_page_uniformly() {
    const PAGE: usize = 4096;
    const ROUNDS: usize = 24_000;
    // Pages with one, four and two slots.
    let batch = [0x1000, 0x2000, 0x2400, 0x2800, 0x2c00, 0x5000, 0x5800];
    let mut shuffle = Shuffle {
        bytes: [0; 256],
        left: 0,
    };
    let mut orders = std::collections::BTreeMap::<_, usize>::new();
    let mut pairs = [0usize; 2];
    for _ in 0..ROUNDS {
        let mut slots = batch.map(core::ptr::without_provenance_mut::<u8>);
        shuffle.within_pages(&mut slots, PAGE);
        let slots = slots.map(|p| p.addr());
        assert!(slots.iter().zip(batch).all(|(a, b)| a / PAGE == b / PAGE));
        let mut sorted = slots;
        sorted.sort();
        assert_eq!(sorted, batch);
        *orders.entry([slots[1], slots[2], slots[3], slots[4]]).or_default() += 1;
        pairs[(slots[5] == batch[5]) as usize] += 1;
    }
    // Each of the 24 orders is expected 1000 times, with a standard
    // deviation of about 31. Allow for eight of those.
    assert_eq!(orders.len(), 24);
    assert!(orders.values().all(|n| n.abs_diff(ROUNDS / 24) < 250), "{orders:?}");
    assert!(pairs[0].abs_diff(ROUNDS / 2) < 620, "{pairs:?}");
}
