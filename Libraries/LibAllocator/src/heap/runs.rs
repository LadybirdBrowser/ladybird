/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Large or unusually aligned allocations. Each domain has an independent
//! region with a bump pointer and a size-indexed set of holes. Adjacent
//! holes merge at free time. An allocation can grow in place at the end
//! of the region or into the next hole. All bookkeeping is out of line.

use super::classes::RUN_SHARDS;
use super::{Layout, PARTITIONS, Shared, Statistics, os};
use core::ptr::null_mut;

// One-based indices leave zero for a missing neighbor or empty list.
// A partition has its own payload, tags, live bitmap and free lists.
const UNIT: usize = 64;
const MIN: u32 = 16;

const fn metadata_stride(layout: Layout) -> usize {
    let units = layout.run_stride() / UNIT;
    units + units / 8
}

// The first words of every partition's live bitmap share a page after the
// other metadata. They cover the first 512 KiB of runs.
const HEAD_WORDS: usize = 128;

pub(super) const fn metadata_size(layout: Layout) -> usize {
    PARTITIONS * (metadata_stride(layout) + HEAD_WORDS * size_of::<u64>())
}

// Store the same boundary tag at both ends of a run. One byte per unit
// covers the common case. A long run has plenty of room for two copies of
// the full length. This lets free inspect either neighbor in constant time.
const FREE: u8 = 0x80;
const LONG: u8 = 0x7f;

// A hole can borrow space *between its tags* for links. No allocator
// pointers, sizes or list links are stored in the user's writable memory.
#[repr(C, packed)]
struct Links {
    prev: u32,
    next: u32,
    dirty: u32,
    // Parts of the hole may be decommitted.
    gone: bool,
    // The epoch in which the hole last changed.
    epoch: u8,
}
const LENGTH_OFFSET: usize = 1 + size_of::<Links>();
const _: () = assert!(MIN as usize > LENGTH_OFFSET);
const _: () = assert!(LONG as usize > LENGTH_OFFSET + 2 * size_of::<u32>());
const _: () = assert!(Layout::MAX.run_stride() / UNIT * 3 < u32::MAX as usize);

// Runs under 32 KiB have a bucket for each length. Longer runs share eight
// buckets per doubling. Only a request's own shared bucket and unusual
// alignments require a search. Each bit in active covers 64 buckets.
const EXACT: usize = 512;
const BUCKETS: usize = EXACT + 8 * (u32::BITS - EXACT.ilog2()) as usize;
const _: () = assert!(BUCKETS.div_ceil(64) <= 64);

// A search looks at no more than this many holes that may turn out not to fit.
// Any number of them can be too short or badly aligned, and the search holds
// the region's lock.
const SEARCH_LIMIT: usize = 16;

#[inline]
fn bucket(units: u32) -> usize {
    let units = units as usize;
    if units < EXACT {
        return units;
    }
    let log = units.ilog2();
    EXACT + 8 * (log - EXACT.ilog2()) as usize + (units >> (log - 3) & 7)
}

// NB: Keep less dirty memory on macOS, but enough for the memory
//     that a burst of frees returns shortly before it is reused.
//     Each discarded page costs a system call and a fault to reuse.
const MAX_DIRTY: usize = if cfg!(target_os = "macos") {
    4 * 1024 * 1024
} else {
    32 * 1024 * 1024
};

// Holes that nothing touches for one to two epochs return their pages. The
// limit above only has to bound a burst, so it can leave room to reuse memory.
const EPOCH_MS: usize = 50;

pub(super) struct Runs {
    place: Place,
    heads: [u32; BUCKETS],
    available: [u64; BUCKETS.div_ceil(64)],
    active: u64,
    end: u32,
    high: u32,
    // Payload bytes that are committed and that core dumps include, except
    // in holes marked as gone. Nothing past `committed` is committed.
    dumped: usize,
    committed: usize,
    dirty: u32,
    live: usize,
    returned: u64,
    epoch: u8,
    epoch_start: usize,
    // The furthest end in this epoch, up to the last time it moved back.
    recent_end: u32,
    // Counts frees to avoid reading the clock for each one.
    frees: u8,
}

// Where a region and its metadata lie. This never changes, so each region
// keeps it once it is used rather than derive it for every operation.
#[derive(Clone, Copy)]
pub(super) struct Place {
    // Null before the first use.
    data: *mut u8,
    tags: *mut u8,
    bitmap: *mut u64,
    // The first shard keeps its first words apart from the rest.
    head: *mut u64,
    head_words: usize,
    granule: usize,
    max_dirty: usize,
    stride: usize,
    page: usize,
}

impl Place {
    #[cold]
    fn new(state: &Shared, index: usize) -> Self {
        let (shard, partition) = (index / PARTITIONS, index % PARTITIONS);
        debug_assert!(shard < RUN_SHARDS);
        let layout = state.layout;
        let base = state.data.wrapping_add(layout.slab_bytes());
        let stride = layout.run_stride();
        // Skipping the start of a region shortens it. Units and side metadata
        // count from the first byte in use.
        let stagger = layout.run_stagger(partition);
        let data = base.wrapping_add(partition * stride + stagger);
        let tags = base.wrapping_add(PARTITIONS * stride + partition * metadata_stride(layout));
        let bitmap = tags.wrapping_add(stride / UNIT).cast::<u64>();
        if shard != 0 {
            let stride = layout.run_shard_stride();
            let offset = layout.first_run_shard_stride() + (shard - 1) * stride;
            return Self {
                data: data.wrapping_add(offset),
                tags: tags.wrapping_add(offset / UNIT),
                bitmap: bitmap.wrapping_add(offset / UNIT / 64),
                head: null_mut(),
                head_words: 0,
                granule: 128 * 1024,
                max_dirty: MAX_DIRTY / 4,
                stride: stride - stagger,
                page: state.page,
            };
        }
        Self {
            data,
            tags,
            bitmap,
            head: base
                .wrapping_add(PARTITIONS * (stride + metadata_stride(layout)))
                .cast::<u64>()
                .wrapping_add(partition * HEAD_WORDS),
            head_words: HEAD_WORDS,
            granule: os::DUMP_GRANULE,
            max_dirty: MAX_DIRTY,
            stride: layout.first_run_shard_stride() - stagger,
            page: state.page,
        }
    }
}

pub(super) struct Region<'a> {
    state: &'a Shared,
    place: Place,
}

impl core::ops::Deref for Region<'_> {
    type Target = Place;

    #[inline]
    fn deref(&self) -> &Place {
        &self.place
    }
}

impl<'a> Region<'a> {
    /// # Safety
    /// Only use this region under the matching partition lock for
    /// the lifetime of the heap.
    pub unsafe fn new(state: &'a Shared, index: usize) -> Self {
        Self {
            state,
            place: Place::new(state, index),
        }
    }

    // Commit the payload before the unit `end` with its tags and live bits,
    // and include it in core dumps. Commit the payload last so failure
    // cannot leave an untracked payload beyond the old end.
    fn extend(&self, dumped: &mut usize, end: u32) -> bool {
        let bytes = (end as usize - 1) * UNIT;
        if bytes <= *dumped {
            return true;
        }
        let granule = os::step(*dumped, self.granule);
        let new = bytes.next_multiple_of(granule).min(self.stride - self.page);
        // A run may read the tag of the unit just past its end.
        let first = *dumped / UNIT;
        let last = (new / UNIT + 2).min(self.stride / UNIT);
        let words = |from: usize, to: usize| {
            // SAFETY: Both parts of the bitmap belong to this partition.
            from >= to
                || unsafe {
                    self.state
                        .commit(self.bit(from as u32 * 64).0.cast(), (to - from) * size_of::<u64>())
                }
        };
        let (from, to) = (first / 64, last.div_ceil(64));
        // SAFETY: The payload lies inside the partition, before its guard
        // page. The tags and live bits lie in its side metadata.
        unsafe {
            if !self.state.commit(self.tags.add(first), last - first)
                || !words(from, to.min(self.head_words))
                || !words(from.max(self.head_words), to)
                || !self.state.commit(self.data.add(*dumped), new - *dumped)
            {
                return false;
            }
            os::set_dumpable(self.data.add(*dumped), new - *dumped, true);
        }
        *dumped = new;
        true
    }

    fn limit(&self) -> u32 {
        // A whole OS page at the far end of each partition stays protected.
        ((self.stride - self.page) / UNIT + 1) as u32
    }

    fn aligned(&self, start: u32, multiple: u32) -> u32 {
        let address = self.data.addr() / UNIT + start as usize - 1;
        start + (address.wrapping_neg() & (multiple as usize - 1)) as u32
    }

    fn tag(&self, i: u32) -> *mut u8 {
        debug_assert!((i as usize) < self.stride / UNIT);
        self.tags.wrapping_add(i as usize)
    }

    unsafe fn length(&self, i: u32, last: bool) -> u32 {
        // SAFETY: i is a boundary. Long runs reserve extra bytes inside it.
        unsafe {
            let tag = self.tag(i);
            let short = *tag & !FREE;
            if short < LONG {
                short as u32
            } else {
                let p = if last {
                    tag.sub(size_of::<u32>())
                } else {
                    tag.add(LENGTH_OFFSET)
                };
                p.cast::<u32>().read_unaligned()
            }
        }
    }

    unsafe fn mark(&self, start: u32, units: u32, free: bool) {
        debug_assert!(units != 0 && start + units <= self.limit());
        // SAFETY: Caller owns both ends of the interval. The extra lengths
        // in long runs overlap neither the links nor the opposite boundary.
        unsafe {
            let first = self.tag(start);
            let last = self.tag(start + units - 1);
            let value = units.min(LONG as u32) as u8 | if free { FREE } else { 0 };
            *first = value;
            *last = value;
            if units >= LONG as u32 {
                first.add(LENGTH_OFFSET).cast::<u32>().write_unaligned(units);
                last.sub(size_of::<u32>()).cast::<u32>().write_unaligned(units);
            }
        }
    }

    fn links(&self, i: u32) -> *mut Links {
        self.tag(i).wrapping_add(1).cast()
    }

    fn bit(&self, i: u32) -> (*mut u64, u64) {
        let word = i as usize / 64;
        let bitmap = if word < self.head_words { self.head } else { self.bitmap };
        (bitmap.wrapping_add(word), 1 << (i % 64))
    }

    fn index(&self, p: *mut u8) -> u32 {
        let offset = p.addr().wrapping_sub(self.data.addr());
        assert!(offset < self.stride - self.page && offset.is_multiple_of(UNIT));
        let i = (offset / UNIT + 1) as u32;
        // A stale boundary inside a merged run is never proof of liveness.
        // SAFETY: i is within this partition and its lock protects the bit.
        let (word, mask) = self.bit(i);
        assert!(unsafe { *word } & mask != 0);
        i
    }

    // Only advise complete OS pages. Live objects may share a page with
    // either edge of a hole, especially on 16 KiB hosts.
    unsafe fn discard(&self, start: u32, end: usize) -> Option<u64> {
        let lo = ((start as usize - 1) * UNIT).next_multiple_of(self.page);
        let hi = end & !(self.page - 1);
        if hi <= lo {
            return Some(0);
        }
        // SAFETY: The caller owns the unused range. Rounding is inward.
        let returned = unsafe { self.state.discard(self.data.add(lo), hi - lo) };
        (returned != 0).then_some(returned as u64)
    }

    // As discard, but also give up the commitment for a long hole, or for
    // one that is partly decommitted already. Returns whether it did.
    unsafe fn vacate(&self, start: u32, end: usize, gone: bool) -> Option<(u64, bool)> {
        let lo = ((start as usize - 1) * UNIT).next_multiple_of(self.page);
        let hi = end & !(self.page - 1);
        // SAFETY: The caller owns the unused range. Rounding is inward.
        unsafe {
            if os::DECOMMITS && hi > lo && (gone || hi - lo >= os::FIRST_GRANULE) {
                let returned = self.state.decommit(self.data.add(lo), hi - lo);
                (returned != 0).then_some((returned as u64, true))
            } else {
                Some((self.discard(start, end)?, gone))
            }
        }
    }

    // Commit what an allocation from start to end takes from a hole that is
    // partly decommitted. A sliver left at either side forgets that it came
    // from such a hole, so it is committed as well.
    fn restore(&self, hole: u32, hole_end: u32, start: u32, end: u32) -> bool {
        let start = start.saturating_sub(MIN).max(hole) as usize - 1;
        let end = (end + MIN).min(hole_end) as usize - 1;
        // SAFETY: The caller owns the hole, which lies inside the partition.
        unsafe { os::commit(self.data.add(start * UNIT), (end - start) * UNIT) }
    }

    fn reuse(&self, start: u32, units: u32) {
        self.state.reuse(
            self.data.wrapping_add((start as usize - 1) * UNIT),
            units as usize * UNIT,
        );
    }
}

// The caller holds the region's lock and owns the run at p.
pub(super) unsafe fn size(r: &Region, p: *mut u8) -> usize {
    // SAFETY: index verifies an allocated start under this lock.
    unsafe { r.length(r.index(p), false) as usize * UNIT }
}

impl Runs {
    /// # Safety
    /// These are the runs that `state` holds at `index`, and the caller
    /// holds their lock for as long as it uses the region.
    #[inline]
    pub unsafe fn region<'a>(&mut self, state: &'a Shared, index: usize) -> Region<'a> {
        if self.place.data.is_null() {
            self.place = Place::new(state, index);
        }
        Region {
            state,
            place: self.place,
        }
    }

    fn insert(&mut self, r: &Region, start: u32, units: u32, dirty: u32, gone: bool) {
        // SAFETY: Both ends are in the free interval owned by this lock.
        unsafe { r.mark(start, units, true) };
        if units < MIN {
            // A sliver cannot service a request or contain a whole page.
            // Its tags allow it to merge when either neighbor is freed.
            return;
        }
        // A split may leave the dirty part on either side. Track an upper
        // bound until we discard the whole hole or allocate it again.
        let dirty = dirty.min(units);
        self.dirty += dirty;
        let i = bucket(units);
        let head = self.heads[i];
        // SAFETY: Listed holes have room for a Links record after the tag.
        unsafe {
            r.links(start).write(Links {
                prev: 0,
                next: head,
                dirty,
                gone,
                epoch: self.epoch,
            });
            if head != 0 {
                (*r.links(head)).prev = start;
            }
        }
        self.heads[i] = start;
        self.available[i / 64] |= 1 << (i % 64);
        self.active |= 1 << (i / 64);
    }

    // Returns the length of the hole, how much may be dirty, and whether
    // parts may be decommitted.
    fn remove(&mut self, r: &Region, start: u32) -> (u32, u32, bool) {
        // SAFETY: start came from a locked list or a free boundary tag.
        unsafe {
            let units = r.length(start, false);
            if units < MIN {
                return (units, units, false);
            }
            let links = r.links(start).read();
            if links.prev != 0 {
                (*r.links(links.prev)).next = links.next;
            } else {
                let i = bucket(units);
                self.heads[i] = links.next;
                if links.next == 0 {
                    self.available[i / 64] &= !(1 << (i % 64));
                    if self.available[i / 64] == 0 {
                        self.active &= !(1 << (i / 64));
                    }
                }
            }
            if links.next != 0 {
                (*r.links(links.next)).prev = links.prev;
            }
            self.dirty -= links.dirty;
            (units, links.dirty, links.gone)
        }
    }

    // The first bucket with a hole, starting at bucket i.
    #[inline]
    fn occupied_bucket(&self, i: usize) -> Option<usize> {
        if i >= BUCKETS {
            return None;
        }
        let mut word = i / 64;
        let mut mask = self.available[word] & (u64::MAX << (i % 64));
        if mask == 0 {
            let later = self.active & ((u64::MAX - 1) << word);
            if later == 0 {
                return None;
            }
            word = later.trailing_zeros() as usize;
            mask = self.available[word];
        }
        Some(word * 64 + mask.trailing_zeros() as usize)
    }

    // After `limit` holes that do not fit, only consider those that are long
    // enough wherever they start.
    fn find(&self, r: &Region, units: u32, multiple: u32, mut limit: usize) -> u32 {
        let i = bucket(units);
        let mut from = i;
        while let Some(k) = self.occupied_bucket(from) {
            let mut start = self.heads[k];
            // Every run in an exact or later bucket is long enough.
            if multiple == 1 && (k < EXACT || k > i) {
                return start;
            }
            while start != 0 {
                if limit == 0 {
                    let long = bucket(units + multiple - 1);
                    // A shared bucket can also have shorter runs.
                    let long = if long < EXACT { long } else { long + 1 };
                    return self.occupied_bucket(long).map_or(0, |k| self.heads[k]);
                }
                limit -= 1;
                // SAFETY: Reached a listed run via a locked list.
                unsafe {
                    if r.length(start, false) >= r.aligned(start, multiple) - start + units {
                        return start;
                    }
                    start = (*r.links(start)).next;
                }
            }
            from = k + 1;
        }
        0
    }

    pub fn allocate(&mut self, r: &Region, bytes: usize, alignment: usize) -> *mut u8 {
        debug_assert!(alignment.is_power_of_two());
        if bytes >= r.stride || alignment > r.stride {
            return null_mut();
        }
        let units = (bytes.div_ceil(UNIT) as u32).max(MIN);
        let required = (alignment / UNIT).max(1) as u32;
        // Avoid pinning the two edge pages of otherwise page-sized runs.
        // This is a placement preference. Under pressure, try the actual
        // requested alignment before reporting exhaustion.
        let mut multiple = if bytes.is_multiple_of(r.page) {
            required.max((r.page / UNIT) as u32)
        } else {
            required
        };
        let mut hole = self.find(r, units, multiple, SEARCH_LIMIT);
        if hole == 0 {
            // If the region cannot grow, any hole that fits will do.
            let end = r.aligned(self.end.max(1), multiple) + units;
            if end > r.limit() || !r.extend(&mut self.dumped, end) {
                multiple = required;
                hole = self.find(r, units, multiple, usize::MAX);
            }
        }
        let first = if hole == 0 { self.end.max(1) } else { hole };
        let start = r.aligned(first, multiple);
        let end = start + units;
        if hole == 0 {
            if end > r.limit() || !r.extend(&mut self.dumped, end) {
                return null_mut();
            }
            if start > first {
                self.insert(r, first, start - first, self.high.saturating_sub(first), false);
            }
            self.committed = self.committed.max(self.dumped);
            self.end = end;
            self.high = self.high.max(end);
        } else {
            // SAFETY: hole starts a listed hole under this lock.
            let restored =
                unsafe { !(*r.links(hole)).gone || r.restore(hole, hole + r.length(hole, false), start, end) };
            if !restored {
                return null_mut();
            }
            let (available, dirty, gone) = self.remove(r, hole);
            if hole < start {
                self.insert(r, hole, start - hole, dirty, gone);
            }
            if hole + available > end {
                self.insert(r, end, hole + available - end, dirty, gone);
            }
        }
        // SAFETY: The run is unoccupied and lies inside the partition.
        unsafe {
            let (word, mask) = r.bit(start);
            assert_eq!(*word & mask, 0);
            *word |= mask;
            r.mark(start, units, false);
        }
        r.reuse(start, units);
        self.live += units as usize * UNIT;
        r.data.wrapping_add((start as usize - 1) * UNIT)
    }

    // On failure the original run remains live. Return its capacity
    // so the caller can move the contents without looking it up again.
    pub unsafe fn resize(&mut self, r: &Region, p: *mut u8, bytes: usize) -> Result<(), usize> {
        let start = r.index(p);
        // SAFETY: The partition lock covers this live run, its neighbor
        // boundaries and any changes to the free lists.
        unsafe {
            let old = r.length(start, false);
            if bytes >= r.stride {
                return Err(old as usize * UNIT);
            }
            let units = (bytes.div_ceil(UNIT) as u32).max(MIN);
            if units == old {
                return Ok(());
            }
            if units > old {
                let extra = units - old;
                let next = start + old;
                if next == self.end {
                    if start + units > r.limit() || !r.extend(&mut self.dumped, start + units) {
                        return Err(old as usize * UNIT);
                    }
                    self.committed = self.committed.max(self.dumped);
                    self.end = start + units;
                    self.high = self.high.max(self.end);
                } else {
                    if *r.tag(next) & FREE == 0 || r.length(next, false) < extra {
                        return Err(old as usize * UNIT);
                    }
                    let length = r.length(next, false);
                    if length >= MIN && (*r.links(next)).gone && !r.restore(next, next + length, next, next + extra) {
                        return Err(old as usize * UNIT);
                    }
                    let (available, dirty, gone) = self.remove(r, next);
                    if available > extra {
                        self.insert(r, next + extra, available - extra, dirty, gone);
                    }
                }
                r.reuse(start + old, extra);
                self.live += extra as usize * UNIT;
            } else {
                let spare = old - units;
                self.live -= spare as usize * UNIT;
                self.release(r, start + units, spare, spare, false);
            }
            r.mark(start, units, false);
        }
        Ok(())
    }

    pub unsafe fn free(&mut self, r: &Region, p: *mut u8) {
        let mut start = r.index(p);
        // SAFETY: start is live. Both neighbors, if present, have boundary
        // tags protected by this lock. The sentinel tag at zero is empty.
        unsafe {
            let (word, mask) = r.bit(start);
            *word &= !mask;
            let units = r.length(start, false);
            self.live -= units as usize * UNIT;
            if *r.tag(start - 1) & FREE != 0 {
                start -= r.length(start - 1, true);
                let (length, dirty, gone) = self.remove(r, start);
                self.release(r, start, units + length, units + dirty, gone);
            } else {
                self.release(r, start, units, units, false);
            }
        }
    }

    // Merge a free neighbor to the right, or return the entire suffix
    // to the bump allocator. The left neighbor is already occupied.
    fn release(&mut self, r: &Region, start: u32, units: u32, dirty: u32, gone: bool) {
        let next = start + units;
        if next == self.end {
            self.recent_end = self.recent_end.max(self.end);
            self.end = start;
            if gone {
                // The bump allocator commits what lies past here again.
                let end = ((start as usize - 1) * UNIT).next_multiple_of(r.page);
                self.dumped = self.dumped.min(end);
            }
        } else {
            // SAFETY: next is the beginning of a run inside this partition.
            if unsafe { *r.tag(next) } & FREE != 0 {
                let (length, right_dirty, right_gone) = self.remove(r, next);
                self.insert(r, start, units + length, dirty + right_dirty, gone || right_gone);
            } else {
                self.insert(r, start, units, dirty, gone);
            }
        }
        if self.cached_units() as usize * UNIT > r.max_dirty {
            self.collect(r);
        } else if self.cached_units() as usize * UNIT > r.max_dirty / 8 {
            self.frees = self.frees.wrapping_add(1);
            if self.frees.is_multiple_of(32) {
                self.age(r, os::milliseconds());
            }
        }
    }

    // Start a new epoch if the current one is over, and return the pages of
    // the holes and of the tail that did not change during all of it.
    fn age(&mut self, r: &Region, now: usize) {
        if now.saturating_sub(self.epoch_start) < EPOCH_MS {
            return;
        }
        self.epoch_start = now;
        self.epoch = self.epoch.wrapping_add(1);
        let recent = self.recent_end.max(self.end);
        self.recent_end = self.end;
        // SAFETY: As in collect. Nothing past the end is in use.
        unsafe {
            if !os::DECOMMITS && recent < self.high {
                let end = ((self.high as usize - 1) * UNIT).next_multiple_of(r.page);
                if let Some(returned) = r.discard(recent, end) {
                    self.returned += returned;
                    self.high = recent;
                }
            }
            self.discard_holes(r, 2);
        }
    }

    // Return the pages of holes that last changed at least this many epochs
    // ago. No dirty hole outlives the two epochs that age leaves it, so the
    // epoch can wrap around.
    //
    // SAFETY: The caller holds the region's lock.
    unsafe fn discard_holes(&mut self, r: &Region, epochs: u8) {
        let mut active = self.active;
        while active != 0 {
            let i = active.trailing_zeros() as usize;
            let mut buckets = self.available[i];
            while buckets != 0 {
                let mut start = self.heads[64 * i + buckets.trailing_zeros() as usize];
                while start != 0 {
                    // SAFETY: start is a listed hole, disjoint from all live
                    // allocations. The lock prevents its reuse during advice.
                    unsafe {
                        let links = &mut *r.links(start);
                        if links.dirty != 0 && self.epoch.wrapping_sub(links.epoch) >= epochs {
                            let end = (start + r.length(start, false) - 1) as usize * UNIT;
                            if let Some((returned, gone)) = r.vacate(start, end, links.gone) {
                                self.returned += returned;
                                self.dirty -= links.dirty;
                                links.gone = gone;
                                links.dirty = 0;
                            }
                        }
                        start = links.next;
                    }
                }
                buckets &= buckets - 1;
            }
            active &= active - 1;
        }
    }

    fn cached_units(&self) -> u32 {
        self.dirty + (self.high - self.end)
    }

    pub fn collect(&mut self, r: &Region) {
        if self.end == 0 {
            return;
        }
        // SAFETY: The unassigned tail and listed free runs are disjoint
        // from all live allocations. The lock prevents reuse during advice.
        unsafe {
            // No live run follows the tail. Include the last touched
            // page even when the previous end was partway through it.
            let end = ((self.high as usize - 1) * UNIT).next_multiple_of(r.page);
            let keep = if os::DECOMMITS {
                ((self.end as usize - 1) * UNIT)
                    .next_multiple_of(os::FIRST_GRANULE)
                    .min(self.dumped)
            } else {
                end
            };
            if let Some(returned) = r.discard(self.end, end.min(keep)) {
                self.returned += returned;
                if !os::DECOMMITS || self.committed <= keep {
                    self.high = self.end;
                } else if r.state.decommit(r.data.add(keep), self.committed - keep) != 0 {
                    self.returned += end.saturating_sub(keep) as u64;
                    self.dumped = keep;
                    self.committed = keep;
                    self.high = self.end;
                }
            }
            if self.dirty == 0 {
                return;
            }
            self.discard_holes(r, 0);
        }
    }

    pub fn statistics(&self, total: &mut Statistics) {
        total.live_bytes += self.live;
        total.slab_bytes += self.live;
        total.cached_bytes += self.cached_units() as usize * UNIT;
        total.returned_bytes += self.returned;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_run_commits_leave_the_payload_uncommitted() {
        use core::sync::atomic::Ordering;

        let heap = crate::Allocator::new();
        let state = heap.state().unwrap();
        state.runs(0, |runs, r| {
            for address in [
                r.tags,
                r.bit(0).0.cast(),
                r.bit(HEAD_WORDS as u32 * 64).0.cast(),
                r.data,
            ] {
                state.fail_commit_at.store(address, Ordering::Relaxed);
                assert!(runs.allocate(r, 1024 * 1024, 8).is_null());
                assert_eq!(runs.end, 0);
                assert_eq!(runs.dumped, 0);
                assert_eq!(state.payload_commits.load(Ordering::Relaxed), 0);
            }
            state.fail_commit_at.store(null_mut(), Ordering::Relaxed);
            let p = runs.allocate(r, 4096, 8);
            assert!(!p.is_null());
            // SAFETY: The successful retry returned one live run.
            unsafe { runs.free(r, p) };
        });
    }

    #[test]
    fn a_search_gives_up_on_holes_that_do_not_fit() {
        let heap = crate::Allocator::new();
        let state = heap.state().unwrap();
        state.runs(0, |runs, r| {
            let page = r.page;
            // Leave holes that are longer than a page but contain no whole one,
            // and one hole after them that has room for one anywhere.
            let allocate = |runs: &mut Runs, size| {
                let p = runs.allocate(r, size, UNIT);
                assert!(!p.is_null());
                p
            };
            let mut holes = std::vec::Vec::new();
            for _ in 0..4 * SEARCH_LIMIT {
                let start = runs.end.max(1);
                let padding = (r.aligned(start, (page / UNIT) as u32) - start) as usize * UNIT;
                allocate(runs, padding + page + 2 * MIN as usize * UNIT + UNIT);
                holes.push(allocate(runs, page + MIN as usize * UNIT));
            }
            allocate(runs, page + UNIT);
            let long = allocate(runs, 2 * page + UNIT);
            allocate(runs, page + UNIT);
            // SAFETY: Each run is live and freed once.
            unsafe {
                runs.free(r, long);
                for p in holes {
                    runs.free(r, p);
                }
            }
            let units = (page / UNIT) as u32;
            let hole = runs.find(r, units, units, SEARCH_LIMIT);
            assert_eq!(hole as usize - 1, (long.addr() - r.data.addr()) / UNIT);
            assert_eq!(runs.find(r, units, units, usize::MAX), hole);

            // Without that hole, only a new page at the end of the region fits.
            assert_eq!(runs.allocate(r, page, UNIT).addr() % page, 0);
            assert_eq!(runs.find(r, units, units, SEARCH_LIMIT), 0);
            let end = runs.end;
            let p = runs.allocate(r, page, UNIT);
            assert!(p.addr().is_multiple_of(page) && runs.end > end);
        });
    }

    #[test]
    fn a_region_that_cannot_commit_more_searches_all_holes() {
        use core::sync::atomic::Ordering;

        let heap = crate::Allocator::new();
        let state = heap.state().unwrap();
        state.runs(0, |runs, r| {
            // As below, one hole fits, after many shorter ones in its bucket.
            let holes: std::vec::Vec<_> = (0..=2 * SEARCH_LIMIT)
                .map(|i| {
                    let p = runs.allocate(r, if i == 0 { 34 * 1024 } else { 33 * 1024 }, UNIT);
                    assert!(!runs.allocate(r, UNIT, UNIT).is_null());
                    p
                })
                .collect();
            // Use up what is committed.
            while (runs.end as usize - 1) * UNIT + 1024 <= runs.dumped {
                assert!(!runs.allocate(r, 1024, UNIT).is_null());
            }
            // SAFETY: Each run is live and freed once.
            unsafe {
                for &p in &holes {
                    runs.free(r, p);
                }
            }
            let next = r.data.wrapping_add(runs.dumped);
            state.fail_commit_at.store(next, Ordering::Relaxed);
            assert_eq!(runs.allocate(r, 34 * 1024, UNIT), holes[0]);
            assert!(runs.allocate(r, 34 * 1024, UNIT).is_null());
            state.fail_commit_at.store(null_mut(), Ordering::Relaxed);
            assert!(!runs.allocate(r, 34 * 1024, UNIT).is_null());
        });
    }

    #[test]
    fn a_full_region_searches_all_holes() {
        let heap = crate::Allocator::new();
        let state = heap
            .initialize(Layout {
                slab_stride: 512 * 1024,
            })
            .unwrap();
        state.runs(0, |runs, r| {
            // One hole fits. It is at the end of a list of shorter ones that
            // share its bucket.
            const FITS: usize = 34 * 1024;
            const SHORT: usize = 33 * 1024;
            assert_eq!(bucket((FITS / UNIT) as u32), bucket((SHORT / UNIT) as u32));
            let mut holes = std::vec::Vec::new();
            for i in 0..=2 * SEARCH_LIMIT {
                holes.push(runs.allocate(r, if i == 0 { FITS } else { SHORT }, UNIT));
                assert!(!runs.allocate(r, UNIT, UNIT).is_null());
            }
            // Use up the rest of the region.
            while !runs.allocate(r, 1024, UNIT).is_null() {}
            // SAFETY: Each run is live and freed once.
            unsafe {
                for &p in &holes {
                    assert!(!p.is_null());
                    runs.free(r, p);
                }
            }
            assert_eq!(runs.allocate(r, FITS, UNIT), holes[0]);
            assert!(runs.allocate(r, FITS, UNIT).is_null());
        });
    }

    #[test]
    fn only_untouched_free_memory_ages() {
        let heap = crate::Allocator::new();
        let state = heap.state().unwrap();
        state.runs(0, |runs, r| {
            const SIZE: usize = 128 * 1024;
            let [hole, _live, reused, _guard, tail] = core::array::from_fn(|_| {
                let p = runs.allocate(r, SIZE, 8);
                assert!(!p.is_null());
                p
            });
            // Only a sweep returns the tail where it can be decommitted.
            let ages_tail = !os::DECOMMITS;
            // SAFETY: Each run is live and freed once.
            unsafe {
                runs.free(r, hole);
                if ages_tail {
                    runs.free(r, tail);
                }
            }
            let cached = runs.cached_units();
            runs.age(r, 1000);
            runs.age(r, 1000 + EPOCH_MS - 1);
            assert_eq!(runs.cached_units(), cached);

            // SAFETY: This run is live. Its hole is newer than the other one.
            unsafe { runs.free(r, reused) };
            runs.age(r, 1000 + EPOCH_MS);
            assert_eq!(runs.cached_units() as usize * UNIT, SIZE);
            assert_eq!(runs.returned, SIZE as u64 * if ages_tail { 2 } else { 1 });
            runs.age(r, 1000 + 2 * EPOCH_MS);
            assert_eq!(runs.cached_units(), 0);
        });
    }

    #[test]
    fn buckets_are_ordered_by_length() {
        let mut previous = 0;
        for units in (MIN..1 << 20).chain([u32::MAX / 2, u32::MAX]) {
            let i = bucket(units);
            assert!(i >= previous && i < BUCKETS);
            previous = i;
        }
    }

    #[test]
    fn coalescing_recovers_the_padding_before_an_aligned_run() {
        let heap = crate::Allocator::new();
        let state = heap.initialize(Layout { slab_stride: 64 * 1024 }).unwrap();
        let page = state.page;
        state.runs(PARTITIONS - 1, |runs, region| {
            let first = runs.allocate(region, page - UNIT, UNIT);
            let middle = runs.allocate(region, 13 * page, page);
            let last = runs.allocate(region, page, page);
            assert!(!first.is_null() && !middle.is_null() && !last.is_null());
            assert_eq!(middle.addr(), first.addr() + page);
            assert_eq!(last.addr(), middle.addr() + 13 * page);

            // SAFETY: All three runs are live and disjoint. The allocation
            // after the hole remains live throughout collection and reuse.
            unsafe {
                last.write_bytes(0x5a, page);
                runs.free(region, first);
                runs.free(region, middle);
                runs.collect(region);
                let merged = runs.allocate(region, 14 * page, page);
                assert_eq!(merged, first);
                assert_eq!(size(region, merged), 14 * page);
                assert_eq!(runs.resize(region, merged, 15 * page), Err(14 * page));
                assert_eq!(runs.resize(region, merged, page), Ok(()));
                assert_eq!(runs.resize(region, merged, 14 * page), Ok(()));
                assert_eq!(last.read_volatile(), 0x5a);
                runs.free(region, merged);
                runs.free(region, last);
            }

            runs.collect(region);
            let mut stats = Statistics::default();
            runs.statistics(&mut stats);
            assert_eq!(stats.live_bytes, 0);
            assert_eq!(stats.cached_bytes, 0);
            assert!(stats.returned_bytes >= (15 * page) as u64);
        });
    }

    // Holes and the tail lose their commitment at collection and get it back
    // on reuse, whichever way they split and merge in between. Writing to
    // every byte of every run would fault otherwise.
    #[test]
    fn decommitted_ranges_are_usable_again() {
        let heap = crate::Allocator::new();
        let state = heap.state().unwrap();
        let mut seed = 0x2545_f491u32;
        let mut random = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        state.runs(0, |runs, region| {
            let mut live = std::vec::Vec::<(*mut u8, usize, u8)>::new();
            for step in 0..20_000 {
                let fill = step as u8 | 1;
                // SAFETY: Every block in the list is live and has its size.
                unsafe {
                    match random(8) {
                        0..=3 if live.len() < 64 => {
                            let limit = if random(4) == 0 { 1 << 19 } else { 1 << 14 };
                            let size = 1 + random(limit);
                            let p = runs.allocate(region, size, 64 << random(9));
                            assert!(!p.is_null());
                            p.write_bytes(fill, size);
                            live.push((p, size, fill));
                        }
                        4 if !live.is_empty() => {
                            let i = random(live.len());
                            let (p, old, _) = live[i];
                            let size = 1 + random(2 * old);
                            if runs.resize(region, p, size).is_ok() {
                                p.write_bytes(fill, size);
                                live[i] = (p, size, fill);
                            }
                        }
                        5 if random(4) == 0 => runs.collect(region),
                        _ if !live.is_empty() => {
                            let (p, size, fill) = live.swap_remove(random(live.len()));
                            assert_eq!((p.read(), p.add(size - 1).read()), (fill, fill));
                            assert_eq!(p.add(size / 2).read(), fill);
                            runs.free(region, p);
                        }
                        _ => {}
                    }
                }
            }
            for (p, ..) in live {
                // SAFETY: The block is live.
                unsafe { runs.free(region, p) };
            }
            runs.collect(region);
            assert_eq!((runs.live, runs.cached_units()), (0, 0));
            if os::DECOMMITS {
                assert_eq!((runs.dumped, runs.committed), (0, 0));
            }
        });
    }
}
