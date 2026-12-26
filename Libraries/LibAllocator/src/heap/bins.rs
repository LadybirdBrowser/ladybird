/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Each slab belongs to one domain for its entire life. It also keeps its size
//! class, unless the domain runs out of slabs while others are empty. A bin
//! fills the available slab with the lowest address first. Tags, free bitmaps
//! and exact live starts are outside the payload.

use super::classes::{BINS, CLASSES, COUNT, SIZES, size};
use super::{Layout, Lock, PARTITIONS, Shared, Statistics, os};
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

// A slab is a whole number of pages on both 4 KiB and 16 KiB hosts.
pub(super) const SLAB_SIZE: usize = 16 * 1024;
// Reserve for the densest class. Pool::take packs only the mask and
// live bytes needed by the actual class.
const MAX_SLOTS: usize = SLAB_SIZE / SIZES[0];
const _: () = assert!(MAX_SLOTS <= 32 * 64 && super::classes::LIMIT <= 1024);
const MASK_BYTES: usize = MAX_SLOTS / 8 + MAX_SLOTS;
const _: () = assert!(MASK_BYTES.is_multiple_of(64));
// A slab that changes its class to one that needs a longer mask gets a new one
// that suits every class, so no slab ever has more than two.
const MASK_SPACE: usize = 2 * MASK_BYTES;

pub(super) const fn metadata_size(layout: Layout) -> usize {
    metadata_count(layout) * (size_of::<Slab>() + MASK_SPACE) + tag_count(layout) * size_of::<AtomicU64>() + SLAB_SIZE
}

// Side metadata packs the first slabs of every partition together, so a
// process that uses a few slabs in many partitions touches few pages. The
// remaining slabs follow in address order, without gaps in a partition.
const HEAD: usize = 64;
// Slabs committed in one step have adjacent descriptors.
const _: () = assert!(HEAD.is_multiple_of(os::DUMP_GRANULE / SLAB_SIZE));
const _: () = assert!(os::FIRST_GRANULE.is_power_of_two() && os::FIRST_GRANULE >= SLAB_SIZE);

const fn metadata_count(layout: Layout) -> usize {
    PARTITIONS * HEAD + layout.slab_bytes() / SLAB_SIZE
}

// Tags interleave the partitions slab by slab. Every allocation and free looks
// one up, and this index takes no branch or multiplication to compute.
const PARTITION_BITS: u32 = PARTITIONS.next_power_of_two().ilog2();

const fn tag_count(layout: Layout) -> usize {
    (layout.slab_stride / SLAB_SIZE) << PARTITION_BITS
}

fn metadata_index(layout: Layout, n: usize) -> usize {
    let per_partition = layout.slab_stride / SLAB_SIZE;
    debug_assert!(per_partition.is_power_of_two());
    let i = n & (per_partition - 1);
    if i < HEAD {
        (n >> per_partition.trailing_zeros()) * HEAD + i
    } else {
        PARTITIONS * HEAD + n
    }
}

// Tags grow backwards from the guard just before the payload. This keeps
// the lookup independent of the number of slabs in the reservation.
#[inline(always)]
fn tag_address(state: &Shared, n: usize) -> *mut AtomicU64 {
    let slabs_log2 = state.partition_slabs_log2;
    let i = (n & ((1 << slabs_log2) - 1)) << PARTITION_BITS | n >> slabs_log2;
    state
        .data
        .wrapping_sub(SLAB_SIZE)
        .cast::<AtomicU64>()
        .wrapping_sub(i + 1)
}

#[inline(always)]
unsafe fn read_tag(state: &Shared, n: usize) -> Tag {
    // SAFETY: n is the index of a slab in this heap.
    // Once published, a tag only changes while no slot of its slab is in use.
    let entry = unsafe { &*tag_address(state, n) };
    Tag::decode(entry.load(Ordering::Acquire))
}

// Publish the bin and the location of its live marks in one atomic word
// per slab. Zero means unassigned. A tag never changes while a client or a
// cache has a slot of the slab.
#[derive(Clone, Copy)]
pub(super) struct Tag {
    pub index: usize,
    shift: u32,
    distance: usize,
}

impl Tag {
    // Addresses outside the slab pools have no tag in the table.
    const RUN: Self = Self {
        index: BINS,
        shift: 0,
        distance: 0,
    };

    // Low to high: group shift (8 bits), bin (16), byte distance (40).
    fn encode(self) -> u64 {
        const _: () = assert!(BINS <= u16::MAX as usize && metadata_size(Layout::MAX) < 1 << 40);
        (self.distance as u64) << 24 | (self.index as u64) << 8 | self.shift as u64
    }

    fn decode(word: u64) -> Self {
        Self {
            shift: word as u8 as u32,
            index: (word >> 8) as u16 as usize,
            distance: (word >> 24) as usize,
        }
    }

    // One byte for each power-of-two group no wider than a slot.
    // No two starts can share a byte. A nonzero byte identifies the exact
    // 8-byte-aligned start within the group, even for irregular strides.
    #[inline(always)]
    fn mark(p: *mut u8) -> u8 {
        (p.addr() >> 3) as u8 | 0x80
    }

    #[inline(always)]
    fn location(self, data: *mut u8, p: *mut u8) -> *mut AtomicU8 {
        let group = (p.addr() & (SLAB_SIZE - 1)) >> self.shift;
        data.wrapping_sub(self.distance).wrapping_add(group).cast()
    }

    #[inline]
    pub unsafe fn check(self, data: *mut u8, p: *mut u8) {
        // SAFETY: A slab tag names side metadata that is never unmapped.
        let live = unsafe { &*self.location(data, p) };
        assert!(p.addr().is_multiple_of(8) && live.load(Ordering::Relaxed) == Self::mark(p));
    }

    #[inline(always)]
    pub unsafe fn try_release(self, data: *mut u8, p: *mut u8) -> bool {
        // SAFETY: As above. Only one caller can take a live slot, including
        // concurrent frees to different caches. The bin lock synchronizes
        // subsequent reuse by another thread.
        let live = unsafe { &*self.location(data, p) };
        p.addr().is_multiple_of(8)
            && live
                .compare_exchange(Self::mark(p), 0, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
    }
}

#[inline(always)]
pub(super) unsafe fn activate(state: &Shared, p: *mut u8) {
    let data = state.data;
    // SAFETY: p was just taken from a central bitmap or private cache.
    // There is a single writer until the allocation escapes to the caller.
    let t = unsafe { read_tag(state, p.addr().wrapping_sub(data.addr()) / SLAB_SIZE) };
    unsafe { (*t.location(data, p)).store(Tag::mark(p), Ordering::Relaxed) };
}

#[inline(always)]
pub(super) unsafe fn lookup(state: &Shared, p: *mut u8) -> Tag {
    let data = state.data;
    let n = p.addr().wrapping_sub(data.addr()) / SLAB_SIZE;
    if n >= state.slab_count {
        return Tag::RUN;
    }
    // SAFETY: n is inside the slab portion of the reservation.
    let t = unsafe { read_tag(state, n) };
    assert!(t.distance != 0);
    t
}

// A free into a partial slab defers page reclamation for one idle sweep.
// This avoids immediately faulting pages back into a busy slab.
#[repr(u8)]
enum Activity {
    Clean = 0,
    Changed,
    Idle,
}

// Set bits in a mask describe free slots. The words bitmap summarizes
// nonempty mask words, so a refill skips dense parts of the slab cheaply.
struct Slab {
    mask: *mut u64,
    words: u32,
    // Links in the bin's spare list or in its heap of partial slabs. There,
    // prev is the parent of a first child and the left sibling of others.
    next: u32,
    prev: u32,
    child: u32,
    used: u16,
    // How many words the mask and the live bytes can take.
    mask_words: u16,
    activity: Activity,
    // When an empty slab joined its bin's spares, in milliseconds.
    since: usize,
}

impl Slab {
    // SAFETY: The caller holds this slab's bin lock. All slots still
    // owned by a thread or client are marked as assigned in the mask.
    unsafe fn discard_free_pages(&self, state: &Shared, base: *mut u8, size: usize, page: usize) -> (u64, bool) {
        if self.used as usize * size + page > SLAB_SIZE {
            return (0, true);
        }
        let capacity = SLAB_SIZE / size;
        #[expect(
            clippy::disallowed_methods,
            reason = "This nonempty mask belongs to the slab mapping."
        )]
        let mask = unsafe { core::slice::from_raw_parts(self.mask, capacity.div_ceil(64)) };
        let mut returned = 0;
        let mut success = true;
        let mut discard = |start, length| {
            // SAFETY: Only complete free pages in this slab are selected.
            let bytes = unsafe { state.discard(base.add(start), length) };
            returned += bytes;
            success &= bytes == length;
        };
        let mut start = 0;
        for offset in (0..SLAB_SIZE).step_by(page) {
            // Include slots straddling either edge, ignoring tail padding.
            let first = offset / size;
            let end = (offset + page).div_ceil(size).min(capacity);
            if Self::all_free(mask, first, end) {
                continue;
            }
            // Only the whole pages before this occupied page can go.
            discard(start, offset - start);
            start = offset + page;
        }
        discard(start, SLAB_SIZE - start);
        (returned as u64, success)
    }

    fn all_free(mask: &[u64], mut first: usize, end: usize) -> bool {
        while first < end {
            let shift = first % 64;
            let count = (end - first).min(64 - shift);
            let bits = (u64::MAX >> (64 - count)) << shift;
            if mask[first / 64] & bits != bits {
                return false;
            }
            first += count;
        }
        true
    }
}

// Only assigning a new slab takes the pool lock. Reusing an empty
// slab needs just its existing size-class lock.
pub(super) struct Pool {
    count: u32,
    // A Windows pool commits its own masks under the pool lock.
    #[cfg(windows)]
    mask_words: usize,
    // Slabs that core dumps include.
    dumped: u32,
    // Empty, clean slabs that the bins gave up, for any class. There are only
    // any after the pool has handed out all of its slabs.
    free: u32,
}

pub(super) struct Bin {
    // The partial slab with the lowest address, which is the root of a
    // pairing heap of all of them.
    partial: u32,
    // Empty slabs, most recently emptied first. The first `dirty` still
    // have their pages; `oldest` is the last of those.
    spare: u32,
    dirty: u32,
    oldest: u32,
    slabs: u32,
    assigned: usize,
    returned: u64,
    changed: bool,
}

// IDs are one-based within a partition. Each slab has a single
// descriptor, tag and variable-size mask.
pub(super) struct Region<'a> {
    data: *mut u8,
    state: &'a Shared,
    descriptors: *mut Slab,
    first: usize,
    masks: *mut u64,
    pool: &'a Lock<Pool>,
    index: usize,
}

impl<'a> Region<'a> {
    /// # Safety
    /// Access to the bin and the slabs it owns must be serialized by its lock.
    pub unsafe fn new(state: &'a Shared, index: usize) -> Self {
        let partition = index % COUNT / CLASSES;
        let layout = state.layout;
        let first = partition * layout.slab_stride / SLAB_SIZE;
        let metadata = state.data.wrapping_sub(metadata_size(layout));
        let descriptors = metadata_count(layout) * size_of::<Slab>();
        Self {
            state,
            data: state.data.wrapping_add(partition * layout.slab_stride),
            descriptors: metadata.cast::<Slab>(),
            first,
            masks: metadata.wrapping_add(descriptors).cast(),
            pool: &state.pools[partition],
            index,
        }
    }

    fn slab(&self, id: u32) -> *mut Slab {
        let i = metadata_index(self.state.layout, self.first + id as usize - 1);
        self.descriptors.wrapping_add(i)
    }

    fn base(&self, id: u32) -> *mut u8 {
        self.data.wrapping_add((id as usize - 1) * SLAB_SIZE)
    }

    fn capacity(&self) -> usize {
        SLAB_SIZE / size(self.index)
    }

    fn spare_slabs(&self) -> &AtomicU32 {
        &self.state.counters.spare_slabs[self.index % COUNT / CLASSES]
    }

    // The words that a slab of this bin needs for its mask and live bytes.
    // Keep those of each slab on their own cache lines.
    fn mask_words(&self) -> usize {
        let groups = SLAB_SIZE >> size(self.index).ilog2();
        (self.capacity().div_ceil(64) + groups / 8).next_multiple_of(8)
    }
}

impl Pool {
    fn take(&mut self, r: &Region) -> u32 {
        if self.count as usize == Self::capacity(r.state) {
            return self.take_free(r);
        }
        let id = self.count + 1;
        let mask_words = r.mask_words();
        // A failed commit must leave both cursors unchanged.
        #[cfg(windows)]
        let mask = self.next_mask(r, mask_words);
        #[cfg(windows)]
        if mask.is_null() {
            return 0;
        }
        if id > self.dumped {
            let last = (r.state.layout.slab_stride / SLAB_SIZE - 1) as u32;
            // Steps are powers of two that divide what came before, so that
            // one ends at HEAD, where the descriptors move.
            let step = os::step(self.dumped as usize * SLAB_SIZE, os::DUMP_GRANULE);
            let dumped = (self.dumped + (step / SLAB_SIZE) as u32).min(last);
            let slabs = (dumped - self.dumped) as usize;
            // SAFETY: These slabs lie inside the partition, before its guard
            // page. Their descriptors and tags lie in the side metadata,
            // interleaved with those of the other partitions. Looking up an
            // address in a slab past them may fault on Windows, but no
            // allocation has such an address.
            unsafe {
                let first = r.slab(self.dumped + 1).cast::<u8>();
                let end = r.slab(dumped).wrapping_add(1).cast::<u8>();
                // Tags grow backwards.
                let tag = |id: u32| tag_address(r.state, r.first + id as usize - 1);
                let first_tag = tag(dumped).cast::<u8>();
                let tag_bytes = tag(self.dumped + 1).addr() + size_of::<AtomicU64>() - first_tag.addr();
                if !r.state.commit(first, end.addr() - first.addr())
                    || !r.state.commit(first_tag, tag_bytes)
                    || !r.state.commit(r.base(self.dumped + 1), slabs * SLAB_SIZE)
                {
                    return 0;
                }
                os::set_dumpable(r.base(self.dumped + 1), slabs * SLAB_SIZE, true);
            }
            self.dumped = dumped;
        }
        #[cfg(windows)]
        {
            self.mask_words += mask_words;
        }
        #[cfg(not(windows))]
        let mask = self.take_mask(r, mask_words);
        self.count = id;
        // SAFETY: id names a new slab, whose mask is committed and zeroed.
        unsafe {
            (*r.slab(id)).mask = mask;
            (*r.slab(id)).mask_words = mask_words as u16;
            Self::assign(r, id);
        }
        id
    }

    // The last slab would overlap the guard page.
    fn capacity(state: &Shared) -> usize {
        state.layout.slab_stride / SLAB_SIZE - 1
    }

    pub fn is_exhausted(&self, state: &Shared) -> bool {
        self.count as usize == Self::capacity(state)
    }

    pub fn has_free_slab(&self) -> bool {
        self.free != 0
    }

    // Give an empty slab that another bin gave up to this one.
    fn take_free(&mut self, r: &Region) -> u32 {
        let id = self.free;
        if id == 0 {
            return 0;
        }
        // SAFETY: The pool owns the slab, and all slots in it are free. Nobody
        // looks up its tag, except for statistics, which take the pool lock.
        unsafe {
            let slab = &mut *r.slab(id);
            if r.mask_words() > slab.mask_words as usize {
                const WORDS: usize = MASK_BYTES / size_of::<u64>();
                let mask = self.take_mask(r, WORDS);
                if mask.is_null() {
                    return 0;
                }
                slab.mask = mask;
                slab.mask_words = WORDS as u16;
            }
            if !os::commit(r.base(id), SLAB_SIZE) {
                return 0;
            }
            self.free = core::mem::replace(&mut slab.next, 0);
            // The old mask can be where the new live bytes go.
            slab.mask.write_bytes(0, r.mask_words());
            Self::assign(r, id);
        }
        id
    }

    // Returns null if the memory cannot be committed.
    fn take_mask(&mut self, r: &Region, words: usize) -> *mut u64 {
        #[cfg(windows)]
        {
            let mask = self.next_mask(r, words);
            if !mask.is_null() {
                self.mask_words += words;
            }
            mask
        }
        #[cfg(not(windows))]
        r.masks
            .wrapping_add(r.state.mask_words.fetch_add(words, Ordering::Relaxed))
    }

    // Commit the memory for the next mask of a pool. Each has a disjoint range,
    // sized for its densest slabs, so retrying never needs to roll back another
    // pool's reservation.
    #[cfg(windows)]
    fn next_mask(&self, r: &Region, words: usize) -> *mut u64 {
        let words_per_slab = MASK_SPACE / size_of::<u64>();
        let limit = r.state.layout.slab_stride / SLAB_SIZE * words_per_slab;
        if words > limit - self.mask_words {
            return core::ptr::null_mut();
        }
        let mask = r.masks.wrapping_add(r.first * words_per_slab + self.mask_words);
        // SAFETY: The pool lock protects the bounded range above.
        if !unsafe { r.state.commit(mask.cast(), words * size_of::<u64>()) } {
            return core::ptr::null_mut();
        }
        mask
    }

    // SAFETY: The slab is empty and belongs to the bin of this region from now
    // on. Its mask is long enough and zeroed. Both the pool and the bin are
    // locked, and no slot is observable until the mask and tags agree.
    unsafe fn assign(r: &Region, id: u32) {
        let cap = r.capacity();
        let words = cap.div_ceil(64);
        let shift = size(r.index).ilog2();
        // SAFETY: The caller keeps the contract.
        unsafe {
            let slab = &mut *r.slab(id);
            slab.words = u32::MAX >> (32 - words);
            slab.mask.write_bytes(0xff, words);
            *slab.mask.add(words - 1) >>= words * 64 - cap;

            // The following live bytes are zero.
            let live = slab.mask.add(words).cast::<u8>();
            let tag = Tag {
                index: r.index,
                shift,
                distance: r.state.data.addr() - live.addr(),
            };
            let n = (r.base(id).addr() - r.state.data.addr()) / SLAB_SIZE;
            (*tag_address(r.state, n)).store(tag.encode(), Ordering::Release);
        }
    }

    pub fn statistics(&self, state: &Shared, index: usize, total: &mut Statistics) {
        let data = state.data;
        // Count actual live starts. The central bitmap also reserves
        // slots in every thread's cache and delayed reuse queue.
        for id in 0..self.count as usize {
            let offset = index * state.layout.slab_stride + id * SLAB_SIZE;
            // SAFETY: The pool lock covers every change of slab tags and
            // live-byte locations. Each live byte may change concurrently
            // via atomic accesses.
            unsafe {
                let tag = read_tag(state, offset / SLAB_SIZE);
                let stride = size(tag.index);
                let live = tag.location(data, data.add(offset));
                let groups = SLAB_SIZE >> tag.shift;
                for group in 0..groups {
                    if (*live.add(group)).load(Ordering::Relaxed) != 0 {
                        total.live_bytes += stride;
                    }
                }
            }
        }
    }
}

impl Bin {
    // SAFETY: The caller of this and the other functions on the heap holds the
    // bin lock, and the slabs belong to this bin. Here, both are the root of a
    // heap, or zero for an empty one.
    unsafe fn meld(r: &Region, a: u32, b: u32) -> u32 {
        if a == 0 || b == 0 {
            return a | b;
        }
        let (root, child) = (a.min(b), a.max(b));
        // SAFETY: The caller keeps the contract.
        unsafe {
            let first = core::mem::replace(&mut (*r.slab(root)).child, child);
            (*r.slab(child)).next = first;
            (*r.slab(child)).prev = root;
            if first != 0 {
                (*r.slab(first)).prev = child;
            }
        }
        root
    }

    // Make one heap of a slab's children, in pairs so that the next removals
    // find fewer of them.
    unsafe fn meld_children(r: &Region, id: u32) -> u32 {
        // SAFETY: The caller keeps the contract.
        unsafe {
            let mut next = core::mem::replace(&mut (*r.slab(id)).child, 0);
            let mut pairs = 0;
            while next != 0 {
                let a = next;
                let b = Self::detach(r, a);
                next = if b == 0 { 0 } else { Self::detach(r, b) };
                let pair = Self::meld(r, a, b);
                (*r.slab(pair)).next = pairs;
                pairs = pair;
            }
            let mut root = 0;
            while pairs != 0 {
                let pair = pairs;
                pairs = Self::detach(r, pair);
                root = Self::meld(r, root, pair);
            }
            root
        }
    }

    // Returns the next sibling.
    unsafe fn detach(r: &Region, id: u32) -> u32 {
        // SAFETY: The caller keeps the contract.
        let slab = unsafe { &mut *r.slab(id) };
        slab.prev = 0;
        core::mem::replace(&mut slab.next, 0)
    }

    fn add_partial(&mut self, r: &Region, id: u32) {
        // SAFETY: This slab is in no list or heap.
        unsafe {
            Self::detach(r, id);
            (*r.slab(id)).child = 0;
            self.partial = Self::meld(r, self.partial, id);
        }
    }

    fn remove_partial(&mut self, r: &Region, id: u32) {
        // SAFETY: This slab is in the heap.
        unsafe {
            let children = Self::meld_children(r, id);
            if id == self.partial {
                self.partial = children;
                return;
            }
            let prev = (*r.slab(id)).prev;
            let next = Self::detach(r, id);
            if (*r.slab(prev)).child == id {
                (*r.slab(prev)).child = next;
            } else {
                (*r.slab(prev)).next = next;
            }
            if next != 0 {
                (*r.slab(next)).prev = prev;
            }
            self.partial = Self::meld(r, self.partial, children);
        }
    }

    // Visit the slabs of the heap, starting at its root, each before its
    // children. Returns zero after the last one.
    unsafe fn next_partial(r: &Region, mut id: u32) -> u32 {
        // SAFETY: The caller keeps the contract.
        unsafe {
            let slab = &*r.slab(id);
            if slab.child != 0 {
                return slab.child;
            }
            while id != 0 {
                let slab = &*r.slab(id);
                if slab.next != 0 {
                    return slab.next;
                }
                // Go back over the siblings to the parent.
                let mut child = id;
                id = slab.prev;
                while id != 0 && (*r.slab(id)).child != child {
                    child = id;
                    id = (*r.slab(id)).prev;
                }
            }
            0
        }
    }

    fn take_slab(&mut self, r: &Region) -> u32 {
        if self.spare == 0 {
            return r.pool.with(|pool| pool.take(r)).unwrap_or(0);
        }
        let id = self.spare;
        // SAFETY: This bin owns the slab. The clean ones were decommitted.
        if self.dirty == 0 && !unsafe { os::commit(r.base(id), SLAB_SIZE) } {
            return 0;
        }
        // SAFETY: No other bin can take this empty slab. Its free bits
        // already describe every slot and the live bytes are all zero.
        unsafe {
            let next = (*r.slab(id)).next;
            self.spare = next;
            if next != 0 {
                (*r.slab(next)).prev = 0;
            }
        }
        r.spare_slabs().fetch_sub(1, Ordering::Relaxed);
        // The most recently emptied slab is dirty if any is.
        if self.dirty != 0 {
            self.dirty -= 1;
            r.state.counters.dirty_slabs.fetch_sub(1, Ordering::Relaxed);
            if self.dirty == 0 {
                self.oldest = 0;
            }
        }
        id
    }

    fn add_spare(&mut self, r: &Region, id: u32, now: usize) {
        // SAFETY: The bin lock protects the spare list. The slab has just
        // left the partial slabs, so its links are free.
        unsafe {
            let slab = &mut *r.slab(id);
            slab.next = self.spare;
            slab.prev = 0;
            slab.since = now;
            if self.spare != 0 {
                (*r.slab(self.spare)).prev = id;
            }
        }
        self.spare = id;
        r.spare_slabs().fetch_add(1, Ordering::Relaxed);
        if self.dirty == 0 {
            self.oldest = id;
        }
        self.dirty += 1;
        r.state.counters.dirty_slabs.fetch_add(1, Ordering::Relaxed);
    }

    // The oldest dirty slab moves to the clean part of the list, which
    // starts right after it.
    fn discard_oldest(&mut self, r: &Region) -> bool {
        let id = self.oldest;
        // SAFETY: The bin lock prevents reuse during the kernel call.
        unsafe {
            if r.state.decommit(r.base(id), SLAB_SIZE) == 0 {
                return false;
            }
            self.returned += SLAB_SIZE as u64;
            let slab = &mut *r.slab(id);
            slab.activity = Activity::Clean;
            self.oldest = slab.prev;
        }
        self.dirty -= 1;
        r.state.counters.dirty_slabs.fetch_sub(1, Ordering::Relaxed);
        true
    }

    // Let other bins of the partition use the empty slabs of this one. Returns
    // whether it had any.
    pub fn release_spares(&mut self, r: &Region) -> bool {
        self.discard(r, 0);
        // SAFETY: The bin lock protects the spare list. Slabs that could not be
        // discarded come first and stay in this bin.
        let mut id = unsafe {
            let first = if self.dirty == 0 {
                &mut self.spare
            } else {
                &mut (*r.slab(self.oldest)).next
            };
            core::mem::replace(first, 0)
        };
        if id == 0 {
            return false;
        }
        r.pool.with(|pool| {
            while id != 0 {
                // SAFETY: Nothing else refers to this slab any more.
                let slab = unsafe { &mut *r.slab(id) };
                slab.prev = 0;
                let next = core::mem::replace(&mut slab.next, pool.free);
                pool.free = id;
                r.spare_slabs().fetch_sub(1, Ordering::Relaxed);
                id = next;
            }
        });
        true
    }

    fn discard(&mut self, r: &Region, keep: u32) {
        while self.dirty > keep {
            if !self.discard_oldest(r) {
                break;
            }
        }
    }

    // A program that frees a large structure often builds another one right
    // away. Empty slabs keep their pages for a while so that it does not
    // fault every page back in. A limit far above that working set bounds
    // a burst between sweeps; past it, a bin that empties another slab
    // gives up its oldest.
    fn decay(&mut self, r: &Region, now: usize) {
        const DECAY_MS: usize = 100;
        const MAX_DIRTY_SLABS: usize = 256 * 1024 * 1024 / SLAB_SIZE;
        // NB: A page discarded on macOS can stay resident until the kernel
        //     needs it, so reusing it costs only a system call. Keep fewer
        //     empty slabs there.
        if cfg!(target_os = "macos") && self.dirty > 2 {
            self.discard(r, 1);
        }
        while self.dirty != 0 {
            // SAFETY: The oldest dirty slab is on this bin's spare list.
            let since = unsafe { (*r.slab(self.oldest)).since };
            // A sweep may have started before this slab joined the spare list.
            if r.state.counters.dirty_slabs.load(Ordering::Relaxed) <= MAX_DIRTY_SLABS
                && now.saturating_sub(since) < DECAY_MS
            {
                break;
            }
            if !self.discard_oldest(r) {
                break;
            }
        }
    }

    pub fn take(&mut self, r: &Region, out: &mut [*mut u8]) -> usize {
        debug_assert!(!out.is_empty());
        // A refill takes as many slots as one nonempty bitmap word
        // can supply. Never open another slab to fill a thread cache.
        if self.partial == 0 {
            let id = self.take_slab(r);
            if id == 0 {
                return 0;
            }
            self.slabs += 1;
            self.add_partial(r, id);
        }
        // Filling the lowest addresses first gives the other slabs time to
        // empty. What lives long then gathers in few slabs, also when far
        // more was live at the time it was allocated.
        let id = self.partial;
        // SAFETY: The bin lock protects this non-full slab and its mask.
        let slab = unsafe { &mut *r.slab(id) };
        let base = r.base(id);
        let stride = size(r.index);
        let word = slab.words.trailing_zeros() as usize;
        let mask = unsafe { &mut *slab.mask.add(word) };
        let count = out.len().min(mask.count_ones() as usize);
        for slot in out[..count].iter_mut().rev() {
            let offset = (word * 64 + mask.trailing_zeros() as usize) * stride;
            *slot = base.wrapping_add(offset);
            *mask &= *mask - 1;
        }
        // A refill takes the lowest free slots in one word in reverse
        // order. Any slots between them are already assigned. Leave the
        // other pages of a discarded slab out of the process footprint.
        #[cfg(target_os = "macos")]
        if r.state.page < SLAB_SIZE || slab.used == 0 {
            let first = out[count - 1];
            r.state.reuse(first, out[0].addr() - first.addr() + stride);
        }
        if *mask == 0 {
            slab.words &= !(1 << word);
        }
        slab.used += count as u16;
        if slab.words == 0 {
            self.remove_partial(r, id);
        }
        self.assigned += count;
        count
    }

    pub fn put(&mut self, r: &Region, slots: &[*mut u8]) {
        let stride = size(r.index);
        // Divide by multiplying. This is exact for every offset in a slab.
        const _: () = assert!(SLAB_SIZE * super::classes::LIMIT < 1 << 32);
        let reciprocal = (1_u64 << 32).div_ceil(stride as u64);
        let capacity = r.capacity();
        for &p in slots {
            let offset = p.addr() - r.data.addr();
            let id = (offset / SLAB_SIZE + 1) as u32;
            let within = offset % SLAB_SIZE;
            let slot = ((within as u64 * reciprocal) >> 32) as usize;
            assert!(offset < r.state.layout.slab_stride && slot < capacity && slot * stride == within);
            // SAFETY: Each slot came from this bin. Its free bit stays
            // clear while assigned to a client, cache or delay queue.
            let slab = unsafe { &mut *r.slab(id) };
            let word = slot / 64;
            let bit = 1 << (slot % 64);
            let mask = unsafe { &mut *slab.mask.add(word) };
            assert_eq!(*mask & bit, 0);
            let full = slab.words == 0;
            *mask |= bit;
            slab.used -= 1;
            slab.words |= 1 << word;
            slab.activity = Activity::Changed;
            let used = slab.used;
            if used != 0 {
                if full {
                    self.add_partial(r, id);
                }
                continue;
            }
            if !full {
                self.remove_partial(r, id);
            }

            // Keep the address and classification even when all of the
            // physical pages are discarded.
            self.slabs -= 1;
            let now = os::milliseconds();
            self.add_spare(r, id, now);
            self.decay(r, now);
        }
        self.changed = true;
        self.assigned -= slots.len();
    }

    pub fn collect(&mut self, r: &Region, page: usize, force: bool, now: usize) {
        if force {
            self.discard(r, 0);
        } else {
            self.decay(r, now);
        }
        if !self.changed {
            return;
        }
        self.changed = false;
        // A live slab on a 16 KiB host cannot have a free page.
        if page == SLAB_SIZE {
            return;
        }
        let size = size(r.index);
        let mut id = self.partial;
        while id != 0 {
            // SAFETY: The bin lock protects the heap and its slabs. Nothing
            // below changes the heap.
            let next = unsafe { Self::next_partial(r, id) };
            let slab = unsafe { &mut *r.slab(id) };
            let base = r.base(id);
            id = next;
            match slab.activity {
                Activity::Clean => continue,
                Activity::Changed if !force => {
                    slab.activity = Activity::Idle;
                    self.changed = true;
                    continue;
                }
                _ => {}
            }
            // SAFETY: The bin lock protects this slab throughout
            // the bitmap scan and the calls to the kernel.
            let (returned, success) = unsafe { slab.discard_free_pages(r.state, base, size, page) };
            self.returned += returned;
            slab.activity = if success { Activity::Clean } else { Activity::Idle };
            self.changed |= !success;
        }
    }

    pub fn statistics(&self, bin: usize, total: &mut Statistics) -> usize {
        total.cached_bytes += self.dirty as usize * SLAB_SIZE;
        total.slab_bytes += self.slabs as usize * SLAB_SIZE;
        total.returned_bytes += self.returned;
        self.assigned * size(bin)
    }
}

#[test]
fn idle_sweeps_keep_newly_emptied_slabs_warm() {
    let heap = crate::Allocator::new();
    let state = heap.state().unwrap();
    let local = heap.local();
    let p = local.malloc(crate::Domain::Data, 64);
    assert!(!p.is_null());
    let index = state.tag(p).index;
    // SAFETY: This handle owns the allocation until free.
    unsafe { local.free(p) };
    local.flush();
    state.bin(index, |bin, r| {
        assert_eq!(bin.dirty, 1);
        // SAFETY: The bin lock protects the only dirty slab.
        unsafe { (*r.slab(bin.oldest)).since = 1000 };
    });

    // The sweep can start before the slab empties and reach its bin afterwards.
    for now in [999, 1000, 1099] {
        state.collect_at(false, now);
        assert_eq!(heap.statistics().cached_bytes, SLAB_SIZE);
        assert_eq!(heap.statistics().returned_bytes, 0);
    }
    state.collect_at(false, 1100);
    assert_eq!(heap.statistics().cached_bytes, 0);
    assert_eq!(heap.statistics().returned_bytes, SLAB_SIZE as u64);
}

#[test]
fn partial_slabs_form_a_heap_by_address() {
    let heap = crate::Allocator::new();
    let state = heap.state().unwrap();
    let index = super::classes::index(crate::Domain::Data as usize, 1024, 8).unwrap();
    state.bin(index, |bin, r| {
        const COUNT: u32 = 200;
        for id in 1..=COUNT {
            assert_eq!(bin.take_slab(r), id);
        }
        let mut expected = std::collections::BTreeSet::new();
        let mut random = 1_u32;
        for _ in 0..20_000 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Remove the root often, as refills do.
            let id = match (random >> 8) % 4 {
                0 if bin.partial != 0 => bin.partial,
                _ => (random >> 16) % COUNT + 1,
            };
            if expected.remove(&id) {
                bin.remove_partial(r, id);
            } else {
                expected.insert(id);
                bin.add_partial(r, id);
            }
            assert_eq!(bin.partial, expected.first().copied().unwrap_or(0));
            if random >> 25 == 0 {
                let mut visited = std::vec::Vec::new();
                let mut id = bin.partial;
                while id != 0 {
                    visited.push(id);
                    // SAFETY: This closure holds the bin lock.
                    id = unsafe { Bin::next_partial(r, id) };
                }
                visited.sort_unstable();
                assert!(visited.iter().eq(&expected));
            }
        }
        while bin.partial != 0 {
            bin.remove_partial(r, bin.partial);
        }
    });
}

#[test]
fn every_slab_has_its_own_metadata() {
    for per_partition in [2, HEAD, 4 * HEAD] {
        let layout = Layout {
            slab_stride: per_partition * SLAB_SIZE,
        };
        let mut used = std::vec![false; metadata_count(layout)];
        for n in 0..PARTITIONS * per_partition {
            let i = metadata_index(layout, n);
            assert!(!core::mem::replace(&mut used[i], true));
        }
    }
}

#[test]
fn irregular_stride_has_distinct_live_marks() {
    let index = SIZES.iter().position(|&n| n == 576).unwrap();
    let heap = super::Allocator::new();
    let state = heap.initialize(Layout::MIN).unwrap();
    let data = state.data;
    // SAFETY: This test owns every slot in the slab.
    state.bin(index, |bin, region| unsafe {
        let mut slots = [core::ptr::null_mut(); SLAB_SIZE / 576];
        assert_eq!(bin.take(region, &mut slots), slots.len());
        for &p in &slots {
            activate(state, p);
        }
        let mut stats = Statistics::default();
        let pool = index / CLASSES;
        state.pools[pool].with(|p| p.statistics(state, pool, &mut stats));
        assert_eq!(stats.live_bytes, slots.len() * 576);
        for &p in &slots {
            let tag = lookup(state, p);
            assert_eq!(tag.index, index);
            assert_eq!(heap.reserved_domain(p), Some(crate::Domain::General));
            let interior = p.add(568);
            assert!(!lookup(state, interior).try_release(data, interior));
            tag.check(data, p);
            assert!(tag.try_release(data, p));
        }
        bin.put(region, &slots);
        bin.collect(region, state.page, true, 0);
        let mut stats = Statistics::default();
        assert_eq!(bin.statistics(index, &mut stats), 0);
        assert_eq!(stats.slab_bytes, 0);
    });
}

#[cfg(target_os = "macos")]
#[test]
fn a_refill_only_reuses_the_pages_it_touches() {
    let heap = super::Allocator::new();
    let state = heap.state().unwrap();
    let index = super::classes::index(0, 1024, 8).unwrap();
    let mut slots = [core::ptr::null_mut(); 1];
    state.bin(index, |bin, r| {
        assert_eq!(bin.take(r, &mut slots), 1);
        bin.put(r, &slots);
    });
    heap.collect();
    let base = slots[0];
    let discarded = || {
        let mut pages = 0;
        state.for_each_map_word(base, SLAB_SIZE, |word, mask| {
            pages += (word.load(Ordering::Relaxed) & mask).count_ones();
        });
        pages
    };
    let pages = (SLAB_SIZE / state.page) as u32;
    assert_eq!(discarded(), pages);
    state.bin(index, |bin, r| {
        assert_eq!(bin.take(r, &mut slots), 1);
        assert_eq!(discarded(), pages - 1);
        assert_eq!(bin.take(r, &mut slots), 1);
        assert_eq!(discarded(), pages - 1);
    });
}

#[test]
fn failed_slab_commits_leave_the_pool_ready_to_retry() {
    let heap = super::Allocator::new();
    let state = heap.initialize(Layout::MIN).unwrap();
    let index = super::classes::index(0, 8, 8).unwrap();
    state.bin(index, |_, r| {
        r.pool.with(|pool| {
            let failures = [
                #[cfg(windows)]
                r.masks.cast(),
                r.slab(1).cast(),
                tag_address(state, 0).cast(),
                r.base(1),
            ];
            for address in failures {
                state.fail_commit_at.store(address, Ordering::Relaxed);
                assert_eq!(pool.take(r), 0);
                assert_eq!(pool.count, 0);
                assert_eq!(pool.dumped, 0);
                assert_eq!(state.payload_commits.load(Ordering::Relaxed), 0);
                #[cfg(windows)]
                assert_eq!(pool.mask_words, 0);
            }
            state.fail_commit_at.store(core::ptr::null_mut(), Ordering::Relaxed);
            assert_eq!(pool.take(r), 1);
            // SAFETY: The pool has initialized its first slab.
            assert_eq!(unsafe { (*r.slab(1)).mask }, r.masks);
        });
    });
}

#[test]
fn an_exhausted_pool_moves_empty_slabs_between_classes() {
    use crate::Domain;
    let heap = super::Allocator::new();
    let state = heap.initialize(Layout { slab_stride: 1 << 20 }).unwrap();
    let local = heap.local();
    let capacity = Pool::capacity(state) * SLAB_SIZE;
    // Visit classes with long, short and irregular masks in turn. Each uses all
    // slabs of the domain.
    for (round, size) in [1024, 8, 576, 16, 1024, 8, 24].into_iter().enumerate() {
        let fill = round as u8 + 1;
        let index = super::classes::index(Domain::Data as usize, size, 8).unwrap();
        let count = capacity / SLAB_SIZE * (SLAB_SIZE / size);
        let mut slots = std::vec::Vec::with_capacity(count);
        for _ in 0..count {
            let p = local.allocate(Domain::Data, size, 8);
            assert!(!p.is_null());
            assert_eq!(state.tag(p).index % COUNT, index);
            // SAFETY: The allocation is live and has this size.
            unsafe { p.write_bytes(fill, size) };
            slots.push(p);
        }
        assert_eq!(heap.statistics().live_bytes, count * size);
        let spares = || state.counters.spare_slabs[Domain::Data as usize].load(Ordering::Relaxed);
        assert_eq!(spares(), 0);
        // Every slab is full now, so the next slot comes from the runs.
        let run = local.allocate(Domain::Data, size, 8);
        assert_eq!(state.tag(run).index, BINS);
        // Other domains still have slabs of their own.
        let other = local.allocate(Domain::String, size, 8);
        assert_eq!(state.tag(other).index % COUNT / CLASSES, Domain::String as usize);
        slots.sort();
        assert!(slots.windows(2).all(|pair| pair[1].addr() - pair[0].addr() >= size));
        // SAFETY: All allocations are live and freed once.
        unsafe {
            for p in slots {
                assert_eq!((p.read(), p.add(size - 1).read()), (fill, fill));
                assert_eq!(local.usable_size(p), size);
                local.free(p);
            }
            local.free(run);
            local.free(other);
        }
        local.flush();
        assert_eq!(heap.statistics().live_bytes, 0);
        assert_eq!(spares() as usize, Pool::capacity(state));
    }
    // One live slot keeps its slab, and all others can still move.
    let p = local.malloc(Domain::Data, 24);
    let mut small = std::vec::Vec::new();
    while let q = local.malloc(Domain::Data, 512)
        && state.tag(q).index != BINS
    {
        small.push(q);
    }
    assert_eq!(small.len(), (Pool::capacity(state) - 1) * (SLAB_SIZE / 512));
    // SAFETY: The slot is live.
    assert_eq!(unsafe { local.usable_size(p) }, 32);
}

#[test]
fn over_alignment_survives_slab_exhaustion() {
    use super::classes::{LIMIT, index};
    use crate::Domain;
    let heap = super::Allocator::new();
    let state = heap.initialize(Layout::MIN).unwrap();
    let local = heap.local();
    let domain = Domain::Data;
    // Leave the next run offset by one 64-byte unit. Reserve every
    // usable slab without touching its payload. The last slab
    // would overlap the guard page.
    let first = local.allocate(domain, LIMIT + 1, 1);
    assert!(!first.is_null());
    let i = index(domain as usize, LIMIT, 1).unwrap();
    state.bin(i, |_, r| {
        r.pool.with(|pool| {
            for id in 1..state.layout.slab_stride / SLAB_SIZE {
                assert_eq!(pool.take(r), id as u32);
            }
            assert_eq!(pool.take(r), 0);
        });
    });
    let aligned = local.allocate(domain, 600, 256);
    assert!(!aligned.is_null());
    assert_eq!(aligned.addr() % 256, 0);
    // SAFETY: All allocations are live and owned by this thread.
    unsafe {
        assert_eq!(local.domain_of(aligned), domain);
        assert!(local.usable_size(aligned) >= 600);
        local.free(aligned);
        local.free(first);
    }
}
