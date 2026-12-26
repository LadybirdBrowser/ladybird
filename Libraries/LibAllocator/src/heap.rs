/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A separately owned heap. The address range of every payload determines
//! its allocation domain for the lifetime of the heap. Allocation failure
//! never transfers a request to another heap or another domain.

mod bins;
mod cache;
mod classes;
#[cfg_attr(windows, path = "heap/os_windows.rs")]
mod os;
mod runs;

use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::ptr::{self, null_mut};
#[cfg(target_os = "macos")]
use core::sync::atomic::AtomicU64;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicUsize, Ordering};

use crate::{Domain, PARTITIONS};
pub(crate) use cache::Cache;

// All regions in a heap shrink together. Once published, this layout is
// immutable, including when a region is exhausted or its pages discarded.
#[derive(Clone, Copy)]
struct Layout {
    slab_stride: usize,
}

impl Layout {
    // At least one usable slab and one slab containing the guard page.
    const MIN: Self = Self {
        slab_stride: 2 * bins::SLAB_SIZE,
    };
    const MAX: Self = Self { slab_stride: 1 << 30 };

    const fn run_stride(self) -> usize {
        4 * self.slab_stride
    }

    // The end of each run region is split between the thread shards. The
    // first shard keeps the rest, which also serves all longer requests.
    const fn run_shard_stride(self) -> usize {
        let stride = self.run_stride() / 32;
        if stride < 16 * 1024 * 1024 { 0 } else { stride }
    }

    const fn first_run_shard_stride(self) -> usize {
        self.run_stride() - (classes::RUN_SHARDS - 1) * self.run_shard_stride()
    }

    // Partitions are a power of two apart. If their runs all began at the
    // same offset, the first pages of every one would compete for the same
    // few sets of the TLB and caches, and those are the busiest pages of
    // most programs. Start the runs of each partition elsewhere instead.
    const fn run_stagger(self, partition: usize) -> usize {
        if self.run_stride() < 64 * 1024 * 1024 {
            0
        } else {
            // The odd multiples run out at 2 MiB, where the low bits start
            // over. The even ones lie halfway between them.
            const ODD_MULTIPLES: usize = 13;
            let multiple = if partition < ODD_MULTIPLES {
                2 * partition + 1
            } else {
                2 * (partition - ODD_MULTIPLES) + 2
            };
            multiple * 80 * 1024
        }
    }

    const fn slab_bytes(self) -> usize {
        PARTITIONS * self.slab_stride
    }

    const fn data_offset(self) -> usize {
        size_of::<Shared>() + bins::metadata_size(self)
    }

    fn length(self) -> usize {
        // Slab tags use the low bits of the address to locate the live
        // mark. Allow for aligning data even on a 4 KiB host.
        let payload = self.slab_bytes() + PARTITIONS * self.run_stride();
        (self.data_offset() + bins::SLAB_SIZE + payload + runs::metadata_size(self) + self.discarded_map_size())
            .next_multiple_of(bins::SLAB_SIZE)
    }

    // One bit for each smallest page of the payload, in whole words.
    const fn discarded_map_size(self) -> usize {
        if cfg!(target_os = "macos") {
            (self.slab_bytes() + PARTITIONS * self.run_stride()).div_ceil(4096 * 64) * size_of::<u64>()
        } else {
            0
        }
    }

    fn reserve(mut self) -> Option<(*mut u8, Self)> {
        while self.slab_stride >= Self::MIN.slab_stride {
            let length = self.length();
            let base = os::reserve(length);
            if !base.is_null() {
                // In a constrained address space, leave seven eighths for
                // other mappings such as GC regions and parser work areas.
                // Bound the temporary probe to twice the largest heap.
                if os::can_reserve((7 * length).min(2 * Self::MAX.length())) {
                    return Some((base, self));
                }
                // SAFETY: Nothing in this reservation has been published.
                unsafe { os::unmap(base, length) };
            }
            self.slab_stride /= 2;
        }
        None
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Statistics {
    /// Usable bytes in allocations held by clients.
    pub live_bytes: usize,
    /// Capacity of slabs in use plus live coalescing runs.
    pub slab_bytes: usize,
    /// Thread-held slots and unused payload retained for reuse.
    pub cached_bytes: usize,
    /// Cumulative successful discard advice, including repeated use of a page.
    pub returned_bytes: u64,
}

// Locks in the shared mapping start zeroed and cannot allocate on first use.
// Only a slab bin may nest a second lock, for its own pool.
// Each lock and the state it guards start a cache line, so that threads
// using neighboring bins do not slow each other down.
#[repr(align(64))]
struct Lock<T> {
    // Unlocked, locked, or locked with a thread waiting in the OS. On macOS,
    // this is an os_unfair_lock, which is also unlocked if zero.
    state: AtomicU32,
    value: UnsafeCell<T>,
}

const UNLOCKED: u32 = 0;
#[cfg(not(target_os = "macos"))]
const LOCKED: u32 = 1;
#[cfg(not(target_os = "macos"))]
const CONTENDED: u32 = 2;

// SAFETY: Only the thread holding the lock can access the value.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    // Returns None if a thread that no longer exists holds the lock, which
    // only happens while a process exits. See os::is_exiting().
    #[inline]
    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        struct Guard<'a, T>(&'a Lock<T>);
        impl<T> Drop for Guard<'_, T> {
            #[inline]
            fn drop(&mut self) {
                self.0.unlock();
            }
        }
        if !self.try_lock() && !self.lock_contended() {
            return None;
        }
        let _guard = Guard(self);
        // SAFETY: Exclusively held until the guard drops.
        Some(f(unsafe { &mut *self.value.get() }))
    }

    #[cfg(not(target_os = "macos"))]
    #[inline]
    fn try_lock(&self) -> bool {
        self.state
            .compare_exchange(UNLOCKED, LOCKED, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    #[cfg(not(target_os = "macos"))]
    #[inline]
    fn unlock(&self) {
        if self.state.swap(UNLOCKED, Ordering::Release) == CONTENDED {
            os::wake_one(&self.state);
        }
    }

    // The kernel knows which thread holds an unfair lock. It lends that thread
    // the priority of those that wait, which may otherwise wait for a thread
    // that does not get to run.
    #[cfg(target_os = "macos")]
    #[inline]
    fn try_lock(&self) -> bool {
        // SAFETY: The state is only used as an unfair lock, and does not move
        // while one is held, as that borrows this lock.
        unsafe { libc::os_unfair_lock_trylock(self.state.as_ptr().cast()) }
    }

    #[cfg(target_os = "macos")]
    #[inline]
    fn unlock(&self) {
        // SAFETY: As above. This thread holds the lock.
        unsafe { libc::os_unfair_lock_unlock(self.state.as_ptr().cast()) };
    }

    // Spin briefly, as below, but let the kernel wait for the holder.
    #[cfg(target_os = "macos")]
    #[cold]
    fn lock_contended(&self) -> bool {
        for _ in 0..128 {
            if self.state.load(Ordering::Relaxed) == UNLOCKED && self.try_lock() {
                return true;
            }
            core::hint::spin_loop();
        }
        // SAFETY: As above. This thread does not hold the lock.
        unsafe { libc::os_unfair_lock_lock(self.state.as_ptr().cast()) };
        true
    }

    // Spin briefly, as critical sections are short. A thread that keeps
    // spinning would take a core from the holder, which may be in the
    // kernel, so wait in the OS until the holder releases the lock.
    #[cfg(not(target_os = "macos"))]
    #[cold]
    fn lock_contended(&self) -> bool {
        let mut spins = 0;
        loop {
            let state = self.state.load(Ordering::Relaxed);
            if state == UNLOCKED {
                if self
                    .state
                    .compare_exchange_weak(UNLOCKED, LOCKED, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    return true;
                }
            } else if state == LOCKED && spins < 128 {
                core::hint::spin_loop();
                spins += 1;
            } else {
                break;
            }
        }
        if os::is_exiting() {
            return false;
        }
        // Once a thread has waited, others may still wait. Take the lock
        // as contended, so that its release wakes the next one.
        while self.state.swap(CONTENDED, Ordering::Acquire) != UNLOCKED {
            os::wait(&self.state, CONTENDED);
        }
        true
    }
}

// Every field accepts zero initialization. The payload and side metadata
// follow this object in a single demand-paged virtual address reservation.
// The two large arrays hold one part per shard, committed on first use.
#[repr(C)]
struct Shared {
    data: *mut u8,
    // Derived from the layout, for the lookup of slab tags.
    slab_count: usize,
    partition_slabs_log2: u32,
    layout: Layout,
    page: usize,
    last_collection: AtomicUsize,
    #[cfg(test)]
    fail_next_discard: core::sync::atomic::AtomicBool,
    #[cfg(test)]
    fail_commit_at: AtomicPtr<u8>,
    #[cfg(test)]
    payload_commits: AtomicUsize,
    // Unix can pack the masks of all partitions together on demand.
    #[cfg(not(windows))]
    mask_words: AtomicUsize,
    counters: Counters,
    pools: [Lock<bins::Pool>; PARTITIONS],
    bins: [Lock<bins::Bin>; classes::BINS],
    runs: [Lock<runs::Runs>; classes::RUN_SHARDS * PARTITIONS],
}

// MADV_FREE_REUSE charges every resident page in its range to the
// process again, even pages the new owner never writes. Replace large
// ranges instead, so a reused buffer only costs the pages it touches.
#[cfg(target_os = "macos")]
const REPLACE_THRESHOLD: usize = 1024 * 1024;

// Every allocation reads the fields before these, so they get a line of
// their own.
#[repr(align(64))]
struct Counters {
    // Empty slabs that still have their pages, in all bins.
    dirty_slabs: AtomicUsize,
    // Empty slabs on the spare lists of all bins of each partition.
    spare_slabs: [AtomicU32; PARTITIONS],
    // Thread caches created so far, which spreads them over the shards.
    caches: AtomicUsize,
    // The bins and runs of every shard up to this one are committed.
    last_shard: AtomicUsize,
}

impl Shared {
    // SAFETY: The caller owns the interval inside the heap reservation.
    unsafe fn commit(&self, base: *mut u8, length: usize) -> bool {
        #[cfg(test)]
        {
            if self.fail_commit_at.load(Ordering::Relaxed) == base {
                return false;
            }
            let offset = base.addr().wrapping_sub(self.data.addr());
            if offset < self.layout.slab_bytes() + PARTITIONS * self.layout.run_stride() {
                self.payload_commits.fetch_add(1, Ordering::Relaxed);
            }
        }
        // SAFETY: The caller keeps the contract.
        unsafe { os::commit(base, length) }
    }

    #[inline]
    fn tag(&self, p: *mut u8) -> bins::Tag {
        unsafe { bins::lookup(self, p) }
    }

    // SAFETY: state points to the reservation of a heap.
    unsafe fn commit_shard(state: *mut Self, shard: usize) -> bool {
        // SAFETY: Both parts lie inside the heap's shared state.
        unsafe {
            let bins = (&raw mut (*state).bins).cast::<Lock<bins::Bin>>();
            let runs = (&raw mut (*state).runs).cast::<Lock<runs::Runs>>();
            (shard >= classes::BIN_SHARDS
                || os::commit(
                    bins.add(shard * classes::COUNT).cast(),
                    classes::COUNT * size_of::<Lock<bins::Bin>>(),
                ))
                && (shard >= classes::RUN_SHARDS
                    || os::commit(
                        runs.add(shard * PARTITIONS).cast(),
                        PARTITIONS * size_of::<Lock<runs::Runs>>(),
                    ))
        }
    }

    // Make a shard usable by the first thread that gets it. Returns the
    // first shard instead at the commit limit.
    fn open_shard(&self, shard: usize) -> usize {
        let last = self.counters.last_shard.load(Ordering::Acquire);
        // Sweeps visit all shards up to the last. Another thread may be
        // about to open one below this, so commit those too.
        for i in last + 1..=shard {
            // SAFETY: This heap's reservation holds every shard. Committing
            // a page again leaves its contents alone.
            if !unsafe { Self::commit_shard(ptr::from_ref(self).cast_mut(), i) } {
                return 0;
            }
        }
        self.counters.last_shard.fetch_max(shard, Ordering::AcqRel);
        shard
    }

    fn bin<R>(&self, index: usize, f: impl FnOnce(&mut bins::Bin, &bins::Region) -> R) -> Option<R> {
        // SAFETY: The reservation lives as long as self, and we only
        // access slab metadata while holding the corresponding bin lock.
        let region = unsafe { bins::Region::new(self, index) };
        self.bins[index].with(|b| f(b, &region))
    }

    #[inline(never)]
    fn take_one(&self, index: usize) -> *mut u8 {
        let mut out = [null_mut()];
        self.bin(index, |bin, r| bin.take(r, &mut out));
        out[0]
    }

    // Once a partition has handed out all of its slabs, let every bin of it use
    // the empty slabs of the others. Returns whether that may help. This takes
    // one bin lock at a time, so the caller must not hold any.
    #[cold]
    #[inline(never)]
    fn share_empty_slabs(&self, partition: usize) -> bool {
        match self.pools[partition].with(|pool| (pool.is_exhausted(self), pool.has_free_slab())) {
            Some((true, false)) => {}
            // Another thread may have been here since the request failed.
            Some((_, has_free_slab)) => return has_free_slab,
            None => return false,
        }
        // Do not visit all bins for each request once every slab is in use.
        if self.counters.spare_slabs[partition].load(Ordering::Relaxed) == 0 {
            return false;
        }
        let mut found = false;
        for shard in 0..self.shards_in_use().min(classes::BIN_SHARDS) {
            let first = shard * classes::COUNT + partition * classes::CLASSES;
            for i in first..first + classes::CLASSES {
                found |= self.bin(i, |bin, r| bin.release_spares(r)).unwrap_or(false);
            }
        }
        found
    }

    #[inline(never)]
    fn put_one(&self, index: usize, p: *mut u8) {
        self.bin(index, |bin, r| bin.put(r, &[p]));
    }

    // The first PARTITIONS indices are the first shard of each partition.
    fn runs<R>(&self, index: usize, f: impl FnOnce(&mut runs::Runs, &runs::Region) -> R) -> Option<R> {
        self.runs[index].with(|runs| {
            // SAFETY: The run regions follow the slabs in this reservation.
            // Each is exclusively accessed under its own lock.
            let region = unsafe { runs.region(self, index) };
            f(runs, &region)
        })
    }

    // Threads get shards in order, so the others are still untouched.
    fn shards_in_use(&self) -> usize {
        1 + self.counters.last_shard.load(Ordering::Acquire)
    }

    fn bins_in_use(&self, shards: usize) -> usize {
        shards.min(classes::BIN_SHARDS) * classes::COUNT
    }

    // Small layouts still shard the slab bins, but share one run region per domain.
    fn run_regions(&self, shards: usize) -> usize {
        if self.layout.run_shard_stride() == 0 {
            PARTITIONS
        } else {
            shards.min(classes::RUN_SHARDS) * PARTITIONS
        }
    }

    #[inline(never)]
    fn large(&self, partition: usize, size: usize, alignment: usize) -> *mut u8 {
        // A failed request must never fall back to a different partition
        // or to an address the OS could later hand to another partition.
        self.runs(partition, |runs, r| runs.allocate(r, size, alignment))
            .unwrap_or(null_mut())
    }

    // Threads allocate buffers of moderate size from their own shard, so
    // that they do not wait for each other. Longer ones share a region.
    #[inline(never)]
    fn large_in(&self, shard: usize, partition: usize, size: usize, alignment: usize) -> *mut u8 {
        const SHARD_LIMIT: usize = 64 * 1024;
        if shard != 0 && size <= SHARD_LIMIT && alignment <= SHARD_LIMIT && self.layout.run_shard_stride() != 0 {
            let p = self.runs(shard * PARTITIONS + partition, |runs, r| {
                runs.allocate(r, size, alignment)
            });
            if let Some(p) = p
                && !p.is_null()
            {
                return p;
            }
        }
        self.large(partition, size, alignment)
    }

    // The discarded-page map follows the run metadata.
    #[cfg(target_os = "macos")]
    fn discarded_map(&self) -> *const AtomicU64 {
        let offset =
            self.layout.slab_bytes() + PARTITIONS * self.layout.run_stride() + runs::metadata_size(self.layout);
        self.data.wrapping_add(offset).cast()
    }

    // Visit the map bits of every page that overlaps [base, base + length),
    // one word at a time.
    #[cfg(target_os = "macos")]
    fn for_each_map_word(&self, base: *mut u8, length: usize, mut f: impl FnMut(&AtomicU64, u64)) {
        let offset = base.addr() - self.data.addr();
        let mut page = offset / self.page;
        let end = (offset + length).div_ceil(self.page);
        while page < end {
            let shift = page % 64;
            let count = (end - page).min(64 - shift);
            let mask = (u64::MAX >> (64 - count)) << shift;
            // SAFETY: The map covers every page of the payload.
            f(unsafe { &*self.discarded_map().add(page / 64) }, mask);
            page += count;
        }
    }

    // As discard, but the caller commits the interval again before use.
    // SAFETY: The caller owns the unused, page-aligned interval.
    unsafe fn decommit(&self, base: *mut u8, length: usize) -> usize {
        // SAFETY: The caller keeps the contract.
        unsafe {
            if os::DECOMMITS {
                #[cfg(test)]
                if length != 0 && self.fail_next_discard.swap(false, Ordering::Relaxed) {
                    return 0;
                }
                os::decommit(base, length)
            } else {
                self.discard(base, length)
            }
        }
    }

    // SAFETY: The caller owns the unused, page-aligned interval.
    unsafe fn discard(&self, base: *mut u8, length: usize) -> usize {
        #[cfg(test)]
        if length != 0 && self.fail_next_discard.swap(false, Ordering::Relaxed) {
            return 0;
        }
        // Fresh pages need no reuse advice.
        #[cfg(target_os = "macos")]
        if length >= REPLACE_THRESHOLD {
            let returned = unsafe { os::replace(base, length) };
            if returned != 0 {
                self.for_each_map_word(base, length, |word, mask| {
                    word.fetch_and(!mask, Ordering::Relaxed);
                });
            }
            return returned;
        }
        let returned = unsafe { os::discard(base, length) };
        #[cfg(target_os = "macos")]
        if returned != 0 {
            self.for_each_map_word(base, length, |word, mask| {
                word.fetch_or(mask, Ordering::Relaxed);
            });
        }
        returned
    }

    // Make the kernel count discarded pages in [base, base + length) as
    // ours again before they are handed out. Other pages need no call.
    // NB: Without this, a reused page stays out of the process footprint.
    #[inline]
    fn reuse(&self, base: *mut u8, length: usize) {
        #[cfg(target_os = "macos")]
        {
            let mut discarded = false;
            self.for_each_map_word(base, length, |word, mask| {
                if word.load(Ordering::Relaxed) & mask != 0 {
                    word.fetch_and(!mask, Ordering::Relaxed);
                    discarded = true;
                }
            });
            if discarded {
                let start = base.addr() & !(self.page - 1);
                let end = (base.addr() + length).next_multiple_of(self.page);
                // SAFETY: Every page in the range overlaps the allocation
                // the caller is about to hand out. The advice is harmless on
                // pages that were never discarded.
                unsafe { os::reuse(base.with_addr(start), end - start) };
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (base, length);
    }

    #[inline]
    fn run_partition(&self, p: *mut u8) -> usize {
        let partition = p.addr().wrapping_sub(self.data.addr() + self.layout.slab_bytes()) / self.layout.run_stride();
        assert!(partition < PARTITIONS);
        partition
    }

    #[inline]
    fn run_index(&self, p: *mut u8) -> usize {
        let partition = self.run_partition(p);
        let start = self.data.addr() + self.layout.slab_bytes() + partition * self.layout.run_stride();
        let first = self.layout.first_run_shard_stride();
        let offset = p.addr() - start;
        if offset < first {
            partition
        } else {
            (1 + (offset - first) / self.layout.run_shard_stride()) * PARTITIONS + partition
        }
    }

    #[inline(never)]
    unsafe fn free_large(&self, p: *mut u8) {
        // SAFETY: p starts a live run in this heap.
        self.runs(self.run_index(p), |runs, r| unsafe { runs.free(r, p) });
    }

    #[inline]
    unsafe fn large_size(&self, p: *mut u8) -> usize {
        // SAFETY: p starts a live run in this heap.
        let index = self.run_index(p);
        self.runs(index, |_, r| unsafe { runs::size(r, p) }).unwrap_or_else(|| {
            // SAFETY: The process is exiting and has no other threads. The
            // one that died cannot have been changing the caller's run.
            unsafe { runs::size(&runs::Region::new(self, index), p) }
        })
    }

    // Several workers may go idle together. Drain every local cache but
    // space out global sweeps to avoid discarding pages about to be reused.
    fn collect_if_due(&self, now: usize) {
        const INTERVAL_MS: usize = 64;
        if now != 0 {
            let last = self.last_collection.load(Ordering::Relaxed);
            if last != 0 && now.saturating_sub(last) < INTERVAL_MS {
                return;
            }
            if self
                .last_collection
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            {
                return;
            }
        }
        self.collect(false);
    }

    // Bins and runs limit how much free storage they keep during a burst.
    // Only an explicit collection needs to walk all partitions.
    fn collect(&self, force: bool) {
        self.collect_at(force, os::milliseconds());
    }

    // An idle sweep releases empty slabs that have been empty for a while.
    fn collect_at(&self, force: bool, now: usize) {
        let shards = self.shards_in_use();
        for i in 0..self.bins_in_use(shards) {
            self.bin(i, |b, r| b.collect(r, self.page, force, now));
        }
        for i in 0..self.run_regions(shards) {
            self.runs(i, |runs, r| runs.collect(r));
        }
    }

    fn statistics(&self) -> Statistics {
        let mut total = Statistics::default();
        let mut assigned = 0usize;
        let shards = self.shards_in_use();
        for i in 0..self.bins_in_use(shards) {
            assigned += self.bin(i, |b, _| b.statistics(i, &mut total)).unwrap_or(0);
        }
        for (i, pool) in self.pools.iter().enumerate() {
            pool.with(|p| p.statistics(self, i, &mut total));
        }
        // A concurrent allocation can become visible between samples.
        total.cached_bytes += assigned.saturating_sub(total.live_bytes);
        for i in 0..self.run_regions(shards) {
            self.runs(i, |runs, _| runs.statistics(&mut total));
        }
        total
    }
}

/// An independent heap. It owns all allocations until freed or until
/// this instance is dropped. It cannot access the process global heap.
/// Safe Rust code should use typed owners instead of raw allocations.
pub struct Allocator {
    state: AtomicPtr<Shared>,
    initialization: Lock<()>,
}

impl Default for Allocator {
    fn default() -> Self {
        Self::new()
    }
}

impl Allocator {
    pub const fn new() -> Self {
        Self {
            state: AtomicPtr::new(null_mut()),
            initialization: Lock {
                state: AtomicU32::new(UNLOCKED),
                value: UnsafeCell::new(()),
            },
        }
    }

    #[inline]
    fn initialized(&self) -> Option<&Shared> {
        // SAFETY: A published state lives until the heap drops.
        unsafe { self.state.load(Ordering::Acquire).as_ref() }
    }

    #[inline]
    fn state(&self) -> Option<&Shared> {
        self.initialized().or_else(|| self.initialize(Layout::MAX))
    }

    #[cold]
    fn initialize(&self, layout: Layout) -> Option<&Shared> {
        // Racing reservations would compete for the same address space
        // and could cause a smaller heap to win even on an idle process.
        self.initialization
            .with(|_| {
                if let Some(state) = self.initialized() {
                    return Some(state);
                }
                let page = os::page_size();
                if !matches!(page, 4096 | 16384) {
                    return None;
                }
                let (base, layout) = layout.reserve()?;
                let state = base.cast::<Shared>();
                // SAFETY: Anonymous pages are zeroed, aligned, and private until
                // this state's publication. Keep the original mapping provenance.
                unsafe {
                    let data = base
                        .add(layout.data_offset())
                        .map_addr(|a| a.next_multiple_of(bins::SLAB_SIZE));
                    // Separate the side metadata and every pair of payload
                    // regions with an inaccessible OS page. A failed protection
                    // request invalidates the entire unpublished heap.
                    let ends = (0..=PARTITIONS)
                        .map(|i| i * layout.slab_stride)
                        .chain((1..=PARTITIONS).map(|i| layout.slab_bytes() + i * layout.run_stride()));
                    for end in ends {
                        if !os::guard(data.add(end).sub(page), page) {
                            os::unmap(base, layout.length());
                            return None;
                        }
                    }
                    if !os::commit(base, offset_of!(Shared, bins)) || !Shared::commit_shard(state, 0) {
                        os::unmap(base, layout.length());
                        return None;
                    }
                    os::set_dumpable(base, layout.length(), false);
                    os::set_dumpable(base, size_of::<Shared>().next_multiple_of(page), true);
                    (*state).data = data;
                    (*state).slab_count = layout.slab_bytes() / bins::SLAB_SIZE;
                    (*state).partition_slabs_log2 = (layout.slab_stride / bins::SLAB_SIZE).ilog2();
                    (*state).layout = layout;
                    (*state).page = page;
                    self.state.store(state, Ordering::Release);
                    Some(&*state)
                }
            })
            .flatten()
    }

    /// A thread-private cache borrowing this heap. The cache flushes on drop.
    pub fn local(&self) -> Local<'_> {
        // Reserve the heap before optional cache storage. A failed
        // reservation must leave room for a later retry by any handle.
        if self.state().is_none() {
            return self.uncached();
        }
        // Anonymous zero-filled storage describes an empty cache. On
        // failure the handle continues to use this heap's shared lists.
        let cache = Cache::create();
        if let (Some(cache), Some(state)) = (unsafe { cache.as_mut() }, self.initialized()) {
            let n = state.counters.caches.fetch_add(1, Ordering::Relaxed);
            cache.set_shard(state.open_shard(Cache::nth_shard(n)));
        }
        Local { owner: self, cache }
    }

    /// Borrow the cache of another handle to this heap.
    ///
    /// # Safety
    /// cache must be null or come from a live handle to this heap on this
    /// thread. The result must not be dropped, as that destroys the cache.
    #[inline(always)]
    pub(crate) const unsafe fn local_with(&self, cache: *mut Cache) -> Local<'_> {
        Local { owner: self, cache }
    }

    /// Use the shared lists directly, including during TLS teardown.
    pub fn uncached(&self) -> Local<'_> {
        Local {
            owner: self,
            cache: null_mut(),
        }
    }

    pub fn allocate(&self, domain: Domain, size: usize, alignment: usize) -> *mut u8 {
        self.uncached().allocate(domain, size, alignment)
    }

    #[inline]
    pub fn calloc(&self, count: usize, size: usize) -> *mut u8 {
        self.uncached().calloc(count, size)
    }

    /// # Safety
    /// p must be null or a live allocation in this heap.
    pub unsafe fn usable_size(&self, p: *mut u8) -> usize {
        unsafe { self.uncached().usable_size(p) }
    }

    /// # Safety
    /// p must be null or an exclusively owned live allocation in this heap.
    pub unsafe fn free(&self, p: *mut u8) {
        unsafe {
            self.uncached().free(p);
        }
    }

    /// Return storage with natural alignment up to 16 bytes. For larger
    /// alignments, allocate a new block and copy the common prefix.
    ///
    /// # Safety
    /// p must be null or an exclusively owned live allocation in this heap.
    pub unsafe fn reallocate(&self, domain: Domain, p: *mut u8, size: usize) -> *mut u8 {
        unsafe { self.uncached().reallocate(domain, p, size) }
    }

    pub fn collect(&self) {
        if let Some(state) = self.initialized() {
            state.collect(true);
        }
    }

    /// Identify the reserved domain containing an address. This is safe
    /// for interior pointers such as a reference to a hash table entry.
    /// No memory at the address is read. A reserved address is not proof
    /// of an allocation, its extent, or liveness.
    pub fn reserved_domain(&self, address: *const u8) -> Option<Domain> {
        let state = self.initialized()?;
        let offset = address.addr().wrapping_sub(state.data.addr());
        let index = if offset < state.layout.slab_bytes() {
            offset / state.layout.slab_stride
        } else {
            (offset - state.layout.slab_bytes()) / state.layout.run_stride()
        };
        Domain::ALL.get(index).copied()
    }

    /// Scan side metadata without flushing thread caches. The counters
    /// form a consistent snapshot only if the heap is quiescent.
    pub fn statistics(&self) -> Statistics {
        self.initialized().map_or_else(Default::default, Shared::statistics)
    }
}

impl Drop for Allocator {
    fn drop(&mut self) {
        let state = *self.state.get_mut();
        if state.is_null() {
            return;
        }
        // SAFETY: All local handles borrow this instance. We are its last user.
        unsafe {
            os::unmap(state.cast(), (*state).layout.length());
        }
    }
}

/// A thread-private handle. Slots held by this cache remain assigned in
/// shared metadata. A live allocation may be freed through any handle to
/// the same allocator.
pub struct Local<'a> {
    owner: &'a Allocator,
    cache: *mut Cache,
}

impl Local<'_> {
    pub(crate) const fn cache(&self) -> *mut Cache {
        self.cache
    }

    #[inline]
    fn run_shard(&self) -> usize {
        // SAFETY: Only this thread can access the cache.
        unsafe { self.cache.as_ref() }.map_or(0, Cache::run_shard)
    }

    /// Allocate raw storage in a domain, for compatibility code and replay.
    /// Use the typed owners when storing Rust values. Returns null on
    /// invalid alignment or allocation failure.
    #[inline(always)]
    pub fn allocate(&self, domain: Domain, size: usize, alignment: usize) -> *mut u8 {
        if !alignment.is_power_of_two() {
            return null_mut();
        }
        let Some(state) = self.owner.state() else {
            return null_mut();
        };
        let partition = domain as usize;
        let Some(i) = classes::index(partition, size, alignment) else {
            return state.large_in(self.run_shard(), partition, size, alignment);
        };
        // SAFETY: Only this thread can access the cache, and no client
        // code runs while a mutable reference is held.
        let Some(p) = (unsafe { self.cache.as_mut() }).and_then(|cache| cache.take(i)) else {
            return Self::refill_and_allocate(self.cache, state, i, size, alignment);
        };
        // SAFETY: p was assigned from a slab in this heap.
        unsafe { bins::activate(state, p) };
        p
    }

    // The stack for this class is empty, or there is no cache.
    // NB: This takes the cache rather than the handle, which callers then
    //     need not have in memory.
    #[cold]
    #[inline(never)]
    fn refill_and_allocate(cache: *mut Cache, state: &Shared, i: usize, size: usize, alignment: usize) -> *mut u8 {
        let refill = || {
            // SAFETY: As above.
            match unsafe { cache.as_mut() } {
                Some(cache) => cache.refill(state, i),
                None => state.take_one(i),
            }
        };
        let mut p = refill();
        if p.is_null() && state.share_empty_slabs(i / classes::CLASSES) {
            p = refill();
        }
        if p.is_null() {
            // Exhausting the slab pool must not lose the alignment that
            // would have been provided by the slab base and stride.
            return state.large(i / classes::CLASSES, size, alignment);
        }
        // SAFETY: p was assigned from a slab in this heap.
        unsafe { bins::activate(state, p) };
        p
    }

    /// Untyped requests have natural alignment up to 16 bytes.
    #[inline(always)]
    pub fn malloc(&self, domain: Domain, size: usize) -> *mut u8 {
        self.allocate(domain, size, if size <= 8 { 8 } else { 16 })
    }

    /// # Safety
    /// p must be null or an exclusively owned live allocation in this heap.
    #[inline(always)]
    pub unsafe fn free(&self, p: *mut u8) {
        if p.is_null() {
            return;
        }
        let state = self.owner.initialized().unwrap();
        unsafe { self.release_slot(state, p, state.tag(p)) };
    }

    // Realloc already decoded the slot when it looked up the old capacity.
    #[inline]
    unsafe fn release_slot(&self, state: &Shared, p: *mut u8, tag: bins::Tag) {
        let i = tag.index;
        if i >= classes::BINS {
            return unsafe { state.free_large(p) };
        }
        // Claim the live start before admitting anything to the cache.
        assert!(unsafe { tag.try_release(state.data, p) });
        // SAFETY: This thread owns the cache until the call returns.
        if let Some(cache) = unsafe { self.cache.as_mut() } {
            cache.put(state, p, i);
        } else {
            state.put_one(i, p);
        }
    }

    #[inline]
    pub fn calloc(&self, count: usize, size: usize) -> *mut u8 {
        self.calloc_in(Domain::General, count, size)
    }

    #[inline]
    pub fn calloc_in(&self, domain: Domain, count: usize, size: usize) -> *mut u8 {
        let Some(bytes) = count.checked_mul(size) else {
            return null_mut();
        };
        let p = self.malloc(domain, bytes);
        // SAFETY: Fresh allocation, including reused or lazily discarded pages.
        if !p.is_null() {
            unsafe {
                p.write_bytes(0, bytes);
            }
        }
        p
    }

    /// # Safety
    /// p must be null or a live allocation in this heap.
    pub unsafe fn usable_size(&self, p: *mut u8) -> usize {
        if p.is_null() {
            return 0;
        }
        let state = self.owner.initialized().unwrap();
        let tag = state.tag(p);
        if tag.index < classes::BINS {
            unsafe { tag.check(state.data, p) };
            classes::size(tag.index)
        } else {
            unsafe { state.large_size(p) }
        }
    }

    /// Identify the domain from allocator metadata, independently of
    /// the Layout and type the caller believes it allocated.
    ///
    /// # Safety
    /// p must be the start of a live allocation in this heap.
    pub unsafe fn domain_of(&self, p: *const u8) -> Domain {
        let state = self.owner.initialized().unwrap();
        let p = p.cast_mut();
        let tag = state.tag(p);
        let id = if tag.index < classes::BINS {
            unsafe { tag.check(state.data, p) };
            tag.index % classes::COUNT / classes::CLASSES
        } else {
            unsafe { state.large_size(p) };
            state.run_partition(p)
        };
        Domain::ALL[id]
    }

    /// Size zero requests a minimum slot. Failure preserves the old allocation.
    /// Return storage with natural alignment up to 16 bytes. For larger
    /// alignments, allocate a new block and copy the common prefix.
    ///
    /// # Safety
    /// p must be null or an exclusively owned live allocation in this heap.
    pub unsafe fn reallocate(&self, domain: Domain, p: *mut u8, size: usize) -> *mut u8 {
        if p.is_null() {
            return self.malloc(domain, size);
        }
        let partition = domain as usize;
        let state = self.owner.initialized().unwrap();
        let tag = state.tag(p);
        let i = tag.index;
        let old = if i < classes::BINS {
            unsafe { tag.check(state.data, p) };
            let old = classes::size(i);
            // The input may have used a smaller explicit alignment. A raw
            // resize must satisfy the same alignment as a fresh malloc.
            if partition == i % classes::COUNT / classes::CLASSES
                && (size <= 8 || p.addr().is_multiple_of(16))
                && size <= old
                && (old - size < 16 || classes::index(partition, size, 8) == Some(i % classes::COUNT))
            {
                return p;
            }
            old
        } else {
            let region = state.run_index(p);
            if region % PARTITIONS == partition && size > classes::LIMIT {
                // SAFETY: The caller owns this live run. A failed
                // resize returns the capacity under the same lock.
                match state.runs(region, |runs, r| unsafe { runs.resize(r, p, size) }) {
                    Some(Ok(())) => return p,
                    Some(Err(old)) => old,
                    None => unsafe { state.large_size(p) },
                }
            } else {
                unsafe { state.large_size(p) }
            }
        };
        let new = self.malloc(domain, size);
        if !new.is_null() {
            // SAFETY: Distinct live slots covering the copied prefix.
            unsafe {
                ptr::copy_nonoverlapping(p, new, old.min(size));
                self.release_slot(state, p, tag);
            }
        }
        new
    }

    pub fn flush(&self) {
        // SAFETY: No allocation can access this thread's cache during flush.
        if let Some(cache) = unsafe { self.cache.as_mut() } {
            cache.flush(self.owner.initialized().unwrap());
        }
    }

    /// Drain this cache and request a global sweep. Concurrent or closely
    /// spaced requests share a sweep. Use force_collect to bypass the idle interval.
    pub fn collect(&self) {
        if let Some(state) = self.owner.initialized() {
            self.flush();
            state.collect_if_due(os::milliseconds());
        }
    }

    /// Drain this cache and immediately sweep all partitions, including
    /// free pages in partially occupied slabs.
    pub fn force_collect(&self) {
        self.flush();
        self.owner.collect();
    }

    /// Call in the single surviving thread of a quiescent, single-threaded
    /// fork. Keep existing allocations, forget the inherited refill order.
    pub fn did_fork(&self) {
        // SAFETY: This thread is the sole owner of its cache.
        if let Some(cache) = unsafe { self.cache.as_mut() } {
            cache.did_fork(self.owner.initialized().unwrap());
        }
    }
}

impl Drop for Local<'_> {
    fn drop(&mut self) {
        if !self.cache.is_null() {
            self.flush();
            // SAFETY: This handle is the sole cache owner.
            unsafe {
                Cache::destroy(self.cache);
            }
        }
    }
}

#[cfg(test)]
mod tests;
