/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Thread-local stacks share one array of slots. Their capacities are
//! fixed at compile time. Only the stack lengths change at run time.

use super::{PARTITIONS, Shared, classes, os};
use classes::{COUNT, SHARDS};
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
pub(super) struct Cache {
    // The first bin of this thread's shard.
    shard: usize,
    shuffle: Shuffle,
    next: [u8; PARTITIONS],
    delayed: [[Delayed; DELAY]; PARTITIONS],
    lengths: [u8; classes::COUNT],
    slots: [*mut u8; SLOTS],
}

impl Cache {
    // The first cache, normally the main thread's, has a shard to itself.
    pub const fn nth_shard(n: usize) -> usize {
        if n == 0 { 0 } else { 1 + (n - 1) % (SHARDS - 1) }
    }

    pub fn set_shard(&mut self, shard: usize) {
        self.shard = shard * COUNT;
    }

    #[inline]
    pub fn shard(&self) -> usize {
        self.shard / COUNT
    }

    #[inline]
    pub fn take(&mut self, state: &Shared, i: usize) -> *mut u8 {
        if self.lengths[i] == 0 {
            return self.refill(state, i);
        }
        self.lengths[i] -= 1;
        self.slots[OFFSETS[i] as usize + self.lengths[i] as usize]
    }

    #[inline(never)]
    fn refill(&mut self, state: &Shared, i: usize) -> *mut u8 {
        // Leave room for frees. Ask for at least two slots so even
        // the largest class can shuffle a fresh page.
        let start = OFFSETS[i] as usize;
        let batch = ((OFFSETS[i + 1] as usize - start) / 2).max(2);
        let output = &mut self.slots[start..start + batch];
        let count = state.bin(self.shard + i, |bin, r| bin.take(r, output)).unwrap_or(0);
        if count == 0 {
            return null_mut();
        }
        self.shuffle.within_pages(&mut output[..count], state.page);
        self.lengths[i] = (count - 1) as u8;
        output[count - 1]
    }

    // The stacks hold slots by class. A slot can belong to any shard's bin.
    #[inline]
    pub fn put(&mut self, state: &Shared, p: *mut u8, bin: usize) {
        // A queued slot stays assigned in the central bitmap but has no live mark.
        let domain = bin % COUNT / classes::CLASSES;
        debug_assert_eq!(domain, (p.addr() - state.data.addr()) / state.layout.slab_stride);
        let next = &mut self.next[domain];
        let index = *next as usize % DELAY;
        let oldest = core::mem::replace(&mut self.delayed[domain][index], Delayed { p, bin });
        *next = next.wrapping_add(1);
        if oldest.p.is_null() {
            return;
        }
        let i = oldest.bin % COUNT;
        let start = OFFSETS[i] as usize;
        if start + self.lengths[i] as usize == OFFSETS[i + 1] as usize {
            self.drain(state, i);
        }
        self.slots[start + self.lengths[i] as usize] = oldest.p;
        self.lengths[i] += 1;
    }

    // A full stack returns its older half. Keeping the rest means a thread
    // that alternates between freeing and allocating does not go straight
    // back to the bin lock for a refill.
    #[inline(never)]
    fn drain(&mut self, state: &Shared, i: usize) {
        let start = OFFSETS[i] as usize;
        let length = self.lengths[i] as usize;
        let count = length.div_ceil(2);
        self.release(state, i, start, count);
        self.slots.copy_within(start + count..start + length, start);
        self.lengths[i] = (length - count) as u8;
    }

    fn drain_all(&mut self, state: &Shared, i: usize) {
        let start = OFFSETS[i] as usize;
        self.release(state, i, start, self.lengths[i] as usize);
        self.lengths[i] = 0;
    }

    // Return slots to the bins of their slabs, one lock per shard.
    fn release(&mut self, state: &Shared, i: usize, start: usize, count: usize) {
        let items = &mut self.slots[start..start + count];
        let mut own = 0;
        for k in 0..count {
            if state.tag(items[k]).index == self.shard + i {
                items.swap(own, k);
                own += 1;
            }
        }
        if own != 0 {
            state.bin(self.shard + i, |bin, r| bin.put(r, &items[..own]));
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

    pub fn flush(&mut self, state: &Shared) {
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

    pub fn did_fork(&mut self, state: &Shared) {
        self.flush(state);
        self.shuffle.clear();
    }
}

// A stack holds up to 4 KiB of slots or 128 pointers, whichever is less.
// Every size class has room for a refill and at least one free.
const MAX_REFILL: usize = 64;
const OFFSETS: [u16; classes::COUNT + 1] = {
    let mut offsets = [0; classes::COUNT + 1];
    let mut i = 0;
    while i < classes::COUNT {
        let slots = 4096 / classes::size(i);
        let capacity = if slots > 2 * MAX_REFILL { 2 * MAX_REFILL } else { slots };
        assert!(capacity >= 2 && capacity <= u8::MAX as usize);
        offsets[i + 1] = offsets[i] + capacity as u16;
        i += 1;
    }
    offsets
};
const SLOTS: usize = OFFSETS[classes::COUNT] as usize;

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
        for i in 0..batch.len() {
            let current = batch[i].addr() & mask;
            first = select_unpredictable(current == previous, first, i);
            previous = current;
            let j = first + self.pick(i - first + 1);
            batch.swap(i, j);
        }
    }

    // Lemire's method: the high byte of byte * n is uniform once products
    // whose low byte falls in the incomplete group are rejected.
    #[inline(always)]
    fn pick(&mut self, n: usize) -> usize {
        loop {
            if self.left == 0 {
                os::random(&mut self.bytes);
                self.left = self.bytes.len();
            }
            self.left -= 1;
            let product = self.bytes[self.left % 256] as usize * n;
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
