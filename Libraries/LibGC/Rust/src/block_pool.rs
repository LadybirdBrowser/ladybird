/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the blocks of the heap come from, and where they go when they are empty.
//!
//! Every block is a 16 KiB slot of one process-wide region, which C++ reserves and which this commits 2 MiB at a time. A
//! slot that was never used belongs to nobody, so the pools of all types take their slots from the same chunk, and a
//! pool for a type that only needs one block costs one block. A slot that was used stays with the pool that took it, so
//! an address that held a cell of one type never holds a cell of another type.
//!
//! Giving the pages of an empty block back to the system is left to a single background thread, the decommit worker,
//! so it never costs a collection time, and a block that is used again before the worker sees it skips the system calls
//! altogether.

use core::ptr::NonNull;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use crate::block::BLOCK_SIZE;
use crate::rust_panic::abort_on_panic;
use crate::{os, sanitizer};

pub const CHUNK_SIZE: usize = 2 * 1024 * 1024;
pub const BLOCKS_PER_CHUNK: usize = CHUNK_SIZE / BLOCK_SIZE;

const _: () = assert!(CHUNK_SIZE.is_multiple_of(BLOCK_SIZE));
const _: () = assert!(BLOCKS_PER_CHUNK == 128);

/// Keep recently freed blocks immediately reusable for a burst of allocations. All the pools that free
/// blocks in this interval share one trip through the worker, even if no more collections follow.
const REUSE_WINDOW: Duration = Duration::from_millis(150);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // NB: Nothing panics while holding these locks without aborting the process, so a poisoned lock never happens.
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn block_pointer(address: usize) -> NonNull<u8> {
    // NB: Blocks are in the heap region, whose provenance rust_gc_heap_region_init() exposed.
    NonNull::new(core::ptr::with_exposed_provenance_mut(address)).expect("a block is never at address 0")
}

/// The part of the heap region that blocks come from: the chunks between the guards at either end.
struct Region {
    base: usize,
    last_chunk_offset: usize,
    chunks: Mutex<Chunks>,
}

struct Chunks {
    next_chunk_offset: usize,
    /// A committed chunk whose pages are faulted in already, which is the next one that blocks come from.
    prepared_chunk: Option<usize>,
    /// The blocks of the current chunk that were never used.
    next_unused_block: usize,
    unused_blocks_end: usize,
    /// Blocks of earlier chunks that were never used, which a run of blocks that did not fit the rest of a chunk left
    /// behind. Single blocks come from these first.
    leftover_blocks: Vec<usize>,
}

static REGION: OnceLock<Region> = OnceLock::new();

fn region() -> &'static Region {
    REGION.get().expect("the heap region is reserved")
}

impl Region {
    fn commit_next_chunk(&self, chunks: &mut Chunks) -> usize {
        assert!(
            chunks.next_chunk_offset <= self.last_chunk_offset,
            "the heap region has room for another chunk"
        );
        let chunk = self.base + chunks.next_chunk_offset;
        // SAFETY: The chunk is within the reserved region, past every chunk committed so far.
        unsafe { os::commit(block_pointer(chunk), CHUNK_SIZE) };
        // NB: Every block of a committed chunk has a descriptor backed by memory, so that any address in the committed
        //     part of the region can be looked up.
        crate::block::commit_descriptors(chunks.next_chunk_offset / BLOCK_SIZE, BLOCKS_PER_CHUNK);
        chunks.next_chunk_offset += CHUNK_SIZE;
        chunk
    }

    /// Takes the next chunk, committed, as the one that unused blocks come from.
    fn take_next_chunk(&self, chunks: &mut Chunks) -> usize {
        let chunk = match chunks.prepared_chunk.take() {
            Some(chunk) => chunk,
            None => self.commit_next_chunk(chunks),
        };
        sanitizer::poison(chunk, CHUNK_SIZE);
        chunk
    }

    /// Takes `count` blocks in a row that were never used. To grow an existing run, only take the
    /// blocks immediately following it.
    fn take_unused_run(&self, count: usize, at: Option<usize>) -> Option<usize> {
        assert!(count > 0);
        let run;
        let mut took_chunk = false;
        {
            let mut chunks = lock(&self.chunks);
            if let Some(start) = at {
                // NB: Even if there is no more space at this address, the caller might still find a
                //     free run big enough for a replacement elsewhere in the pool.
                let end = self.base + self.last_chunk_offset + CHUNK_SIZE;
                if start != chunks.next_unused_block || count > (end - start) / BLOCK_SIZE {
                    return None;
                }
            } else if count == 1
                && let Some(block) = chunks.leftover_blocks.pop()
            {
                return Some(block);
            }
            if chunks.next_unused_block + count * BLOCK_SIZE <= chunks.unused_blocks_end {
                run = chunks.next_unused_block;
            } else {
                let chunk = self.take_next_chunk(&mut chunks);
                if chunk == chunks.unused_blocks_end {
                    // The run starts with the blocks left in the current chunk and goes on into the next one.
                    run = chunks.next_unused_block;
                } else {
                    // NB: The blocks left in the current chunk are not in a row with the next chunk, so they wait for
                    //     single blocks to take them.
                    let mut leftover = chunks.next_unused_block;
                    while leftover < chunks.unused_blocks_end {
                        chunks.leftover_blocks.push(leftover);
                        leftover += BLOCK_SIZE;
                    }
                    run = chunk;
                }
                let mut end = chunk + CHUNK_SIZE;
                // NB: Chunks are committed one after another, and the prepared chunk is always the last one committed,
                //     so the chunks committed after this one follow it in the region.
                while end < run + count * BLOCK_SIZE {
                    let chunk = self.take_next_chunk(&mut chunks);
                    assert_eq!(chunk, end, "the chunks of a run of blocks are in a row");
                    end += CHUNK_SIZE;
                }
                chunks.unused_blocks_end = end;
                took_chunk = true;
            }
            assert!(at.is_none_or(|address| address == run));
            chunks.next_unused_block = run + count * BLOCK_SIZE;
        }
        // NB: Preparing a chunk only pays off where its pages can be faulted in ahead of time. And only a worker that
        //     is already running prepares chunks: starting it here could start a second thread before the process is
        //     sandboxed, which some sandboxes do not allow.
        if took_chunk
            && cfg!(any(target_os = "linux", target_os = "android"))
            && let Some(worker) = DecommitWorker::the_if_started()
        {
            worker.request_prepared_chunk();
        }
        Some(run)
    }

    /// Commits the next chunk and faults its pages in, so that the first touches of its blocks take no page faults on
    /// the thread that allocates them. Runs on the decommit worker.
    fn prepare_chunk(&self) {
        let chunk = {
            let mut chunks = lock(&self.chunks);
            // NB: Running out of the region is left to take_unused_run(), on the thread that needs another chunk.
            if chunks.prepared_chunk.is_some() || chunks.next_chunk_offset > self.last_chunk_offset {
                return;
            }
            let chunk = self.commit_next_chunk(&mut chunks);
            // NB: The chunk is there to take before its pages are in, so that a thread that needs another chunk
            //     meanwhile takes this one rather than commit the next, which might not exist.
            chunks.prepared_chunk = Some(chunk);
            chunk
        };
        // SAFETY: The chunk was just committed. Faulting its pages in leaves their contents alone, so a thread may use
        //         its blocks already.
        unsafe { os::populate(block_pointer(chunk), CHUNK_SIZE) };
    }

    fn committed_end(&self) -> usize {
        self.base + lock(&self.chunks).next_chunk_offset
    }
}

/// The blocks of one type of cell in all heaps.
pub struct BlockPool {
    state: Mutex<PoolState>,
    // An explicit return must also see the runs the worker has taken out of the pool to discard.
    reclamation: Mutex<()>,
}

/// Blocks in a row of the region, which a large cell takes all of. Most runs are single blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    start: usize,
    blocks: usize,
}

impl Run {
    fn size(self) -> usize {
        self.blocks * BLOCK_SIZE
    }

    fn end(self) -> usize {
        self.start + self.size()
    }
}

/// The free runs of a pool. A pool of single blocks normally keeps them in a stack, so it takes and gives back blocks
/// in constant time. A pool of large cells keeps its runs by address, to join each with the runs right before and after
/// it, so that runs freed one after another can be taken as one longer run, and by length, to take the shortest run
/// that is long enough, both in logarithmic time however many runs it has.
#[derive(Default)]
struct FreeRuns {
    /// The blocks of a pool of single blocks.
    single_blocks: Vec<usize>,
    /// How many blocks each run of a pool of large cells has, by the address of its first block.
    by_start: BTreeMap<usize, usize>,
    /// The runs of a pool of large cells, as how many blocks they have and the addresses of their first blocks.
    by_length: BTreeSet<(usize, usize)>,
}

impl FreeRuns {
    fn is_empty(&self) -> bool {
        self.single_blocks.is_empty() && self.by_start.is_empty()
    }

    fn block_count(&self) -> usize {
        self.single_blocks.len() + self.by_start.values().sum::<usize>()
    }

    /// Splits off `count` blocks from a run starting at the requested address, or the shortest run that
    /// fits if any address will do.
    fn take(&mut self, count: usize, at: Option<usize>) -> Option<usize> {
        let (blocks, start) = if let Some(start) = at {
            let &blocks = self.by_start.get(&start)?;
            if blocks < count {
                return None;
            }
            (blocks, start)
        } else {
            if count == 1
                && let Some(block) = self.single_blocks.pop()
            {
                return Some(block);
            }
            *self.by_length.range((count, 0)..).next()?
        };
        self.remove(Run { start, blocks });
        if blocks > count {
            self.insert(Run {
                start: start + count * BLOCK_SIZE,
                blocks: blocks - count,
            });
        }
        Some(start)
    }

    /// Adds `run`, joined with the runs right before and after it if the pool joins its runs.
    fn add(&mut self, mut run: Run, join: bool) {
        if !join {
            debug_assert_eq!(run.blocks, 1, "only pools of large cells have runs of several blocks");
            self.single_blocks.push(run.start);
            return;
        }
        if let Some((&start, &blocks)) = self.by_start.range(..run.start).next_back() {
            let before = Run { start, blocks };
            if before.end() == run.start {
                self.remove(before);
                run = Run {
                    start,
                    blocks: blocks + run.blocks,
                };
            }
        }
        if let Some(&blocks) = self.by_start.get(&run.end()) {
            self.remove(Run {
                start: run.end(),
                blocks,
            });
            run.blocks += blocks;
        }
        self.insert(run);
    }

    fn insert(&mut self, run: Run) {
        self.by_start.insert(run.start, run.blocks);
        self.by_length.insert((run.blocks, run.start));
    }

    fn remove(&mut self, run: Run) {
        self.by_start.remove(&run.start);
        self.by_length.remove(&(run.blocks, run.start));
    }

    /// Takes the block just outside a run being reclaimed, if it is free in this list.
    fn take_neighbor(&mut self, address: usize) -> bool {
        let Some((&start, &blocks)) = self.by_start.range(..=address).next_back() else {
            return false;
        };
        let run = Run { start, blocks };
        if address >= run.end() {
            return false;
        }
        // The run being reclaimed is outside these lists, so its neighbor can only be at one end.
        assert!(address == start || address + BLOCK_SIZE == run.end());
        self.remove(run);
        if blocks > 1 {
            self.insert(Run {
                start: if address == start { start + BLOCK_SIZE } else { start },
                blocks: blocks - 1,
            });
        }
        true
    }

    /// Takes every run out.
    fn take_all(&mut self) -> Vec<Run> {
        let mut runs: Vec<Run> = core::mem::take(&mut self.single_blocks)
            .into_iter()
            .map(|start| Run { start, blocks: 1 })
            .collect();
        runs.extend(
            core::mem::take(&mut self.by_start)
                .into_iter()
                .map(|(start, blocks)| Run { start, blocks }),
        );
        self.by_length.clear();
        runs
    }
}

#[derive(Default)]
struct PoolState {
    /// Blocks whose pages were discarded, which the system may have taken back.
    blocks: FreeRuns,
    /// Blocks returned explicitly, e.g. when a heap went away. Reuse these last, as their pages have to be
    /// faulted in again.
    returned_blocks: FreeRuns,
    /// Blocks that were freed but not discarded yet. They are the first ones to reuse, with no system call at all.
    freshly_freed: FreeRuns,
    /// Whether the pool is one of large cells, which hands out runs of several blocks, and joins its free runs when
    /// they are next to each other. See join_runs().
    joins_runs: bool,
    /// Whether the pool is on the decommit worker's list.
    in_decommit_registry: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reclamation {
    Background,
    Immediate,
}

impl PoolState {
    fn take_for_reclamation(&mut self, mode: Reclamation, page_size: usize) -> Vec<Run> {
        let mut runs = self.freshly_freed.take_all();
        if mode == Reclamation::Background {
            self.in_decommit_registry = false;
        } else if cfg!(any(target_os = "linux", target_os = "android")) {
            // NB: MADV_FREE can leave previously discarded pages resident until the kernel needs them.
            runs.extend(self.blocks.take_all());
        }
        if page_size > BLOCK_SIZE {
            // A previous batch may have freed only part of a page. Take its blocks out of circulation
            // too, up to the page boundary, so the system can reclaim the page once it is all free.
            let mut take = |address| self.blocks.take_neighbor(address) || self.returned_blocks.take_neighbor(address);
            for run in &mut runs {
                while !run.start.is_multiple_of(page_size) && take(run.start - BLOCK_SIZE) {
                    run.start -= BLOCK_SIZE;
                    run.blocks += 1;
                }
                while !run.end().is_multiple_of(page_size) && take(run.end()) {
                    run.blocks += 1;
                }
            }
        }
        runs
    }
}

impl BlockPool {
    pub(crate) fn allocate_block(&self) -> usize {
        self.allocate_run(1)
    }

    /// Makes the pool one of large cells, whose free runs are joined when they are next to each other. An allocator of
    /// large cells does this before it takes any blocks, so that every run the pool ever has is joined.
    pub(crate) fn join_runs(&self) {
        let mut state = lock(&self.state);
        debug_assert!(
            state.joins_runs
                || (state.freshly_freed.is_empty() && state.blocks.is_empty() && state.returned_blocks.is_empty())
        );
        state.joins_runs = true;
    }

    /// Takes `count` blocks in a row, which only ever go back to this pool, as a run of as many blocks.
    pub(crate) fn allocate_run(&self, count: usize) -> usize {
        let start = self.take_run(count, None).expect("a run at any address");
        sanitizer::register_root_region(start, count * BLOCK_SIZE);
        start
    }

    /// Tries to extend an existing run without moving it or touching its contents.
    pub(crate) fn try_grow_run(&self, start: usize, blocks: usize, new_blocks: usize) -> bool {
        assert!(new_blocks > blocks);
        if self
            .take_run(new_blocks - blocks, Some(start + blocks * BLOCK_SIZE))
            .is_none()
        {
            return false;
        }
        sanitizer::unregister_root_region(start, blocks * BLOCK_SIZE);
        sanitizer::register_root_region(start, new_blocks * BLOCK_SIZE);
        true
    }

    fn take_run(&self, count: usize, at: Option<usize>) -> Option<usize> {
        let (run, needs_reuse) = {
            let mut state = lock(&self.state);
            debug_assert!(
                count == 1 || state.joins_runs,
                "only pools of large cells hand out runs"
            );
            if let Some(run) = state.freshly_freed.take(count, at) {
                (Some(run), false)
            } else if let Some(run) = state.blocks.take(count, at) {
                (Some(run), true)
            } else if let Some(run) = state.returned_blocks.take(count, at) {
                (Some(run), true)
            } else {
                (None, false)
            }
        };
        let run = run.or_else(|| region().take_unused_run(count, at))?;
        let size = count * BLOCK_SIZE;
        if needs_reuse {
            // SAFETY: The blocks were discarded or returned to the system after they were freed.
            unsafe { os::reuse(block_pointer(run), size) };
        }
        sanitizer::unpoison(run, size);
        Some(run)
    }

    fn shrink_run(self: &Arc<Self>, start: usize, blocks: usize, keep: usize, defer_decommit: bool) {
        assert!(keep < blocks);
        sanitizer::unregister_root_region(start, blocks * BLOCK_SIZE);
        if keep != 0 {
            sanitizer::register_root_region(start, keep * BLOCK_SIZE);
        }
        let run = Run {
            start: start + keep * BLOCK_SIZE,
            blocks: blocks - keep,
        };
        sanitizer::poison(run.start, run.size());
        let needs_registering = {
            let mut state = lock(&self.state);
            let join = state.joins_runs;
            state.freshly_freed.add(run, join);
            defer_decommit && !core::mem::replace(&mut state.in_decommit_registry, true)
        };
        if needs_registering {
            DecommitWorker::the().register_pending(self.clone());
        }
    }

    pub(crate) fn return_freed_blocks_to_system(&self) {
        self.reclaim(Reclamation::Immediate);
    }

    /// The worker and an explicit return take turns, but other threads can still allocate and free blocks
    /// while the system calls are in progress.
    fn reclaim(&self, mode: Reclamation) {
        let _reclamation = lock(&self.reclamation);
        let page_size = os::discard_granularity();
        let mut runs = lock(&self.state).take_for_reclamation(mode, page_size);
        if runs.is_empty() {
            return;
        }

        // NB: Single blocks can be adjacent even though the pool does not join them. A single call for
        //     the whole range also makes pages reclaimable on systems where a page holds several blocks.
        let mut calls = 0;
        for_each_contiguous_range(&mut runs, |run| {
            // SAFETY: All the blocks of the range are free, so nothing needs their contents.
            unsafe {
                match mode {
                    Reclamation::Background => os::discard(block_pointer(run.start), run.size()),
                    Reclamation::Immediate => os::return_to_system(block_pointer(run.start), run.size()),
                }
            }
            calls += 1;
            if calls == 64 {
                std::thread::yield_now();
                calls = 0;
            }
        });

        let mut state = lock(&self.state);
        // When blocks share a page, even a pool of single blocks needs to find free neighbors by address.
        let join = state.joins_runs || page_size > BLOCK_SIZE;
        let blocks = match mode {
            Reclamation::Background => &mut state.blocks,
            Reclamation::Immediate => &mut state.returned_blocks,
        };
        for run in runs {
            blocks.add(run, join);
        }
    }
}

/// Visits adjacent runs together while keeping the original runs for the pool to reuse.
fn for_each_contiguous_range(runs: &mut [Run], mut visit: impl FnMut(Run)) {
    runs.sort_unstable_by_key(|run| run.start);
    let Some((&first, rest)) = runs.split_first() else {
        return;
    };
    let mut range = first;
    for &run in rest {
        if range.end() == run.start {
            range.blocks += run.blocks;
        } else {
            visit(range);
            range = run;
        }
    }
    visit(range);
}

/// The thread that gives the pages of freed blocks back to the system, and prepares the next chunk.
struct DecommitWorker {
    state: Mutex<WorkerState>,
    condition: Condvar,
}

struct WorkerState {
    pending: Vec<Arc<BlockPool>>,
    decommit_at: Option<Instant>,
    chunk_requested: bool,
}

static DECOMMIT_WORKER: OnceLock<&'static DecommitWorker> = OnceLock::new();

impl DecommitWorker {
    fn the() -> &'static DecommitWorker {
        DECOMMIT_WORKER.get_or_init(|| {
            let worker: &'static DecommitWorker = Box::leak(Box::new(DecommitWorker {
                state: Mutex::new(WorkerState {
                    pending: Vec::new(),
                    decommit_at: None,
                    chunk_requested: false,
                }),
                condition: Condvar::new(),
            }));
            std::thread::Builder::new()
                .name("DecommitWorker".into())
                .spawn(move || abort_on_panic(|| worker.run()))
                .expect("start the decommit worker");
            worker
        })
    }

    fn the_if_started() -> Option<&'static DecommitWorker> {
        DECOMMIT_WORKER.get().copied()
    }

    fn register_pending(&self, pool: Arc<BlockPool>) {
        let mut state = lock(&self.state);
        state.pending.push(pool);
        if state.decommit_at.is_none() {
            state.decommit_at = Some(Instant::now() + REUSE_WINDOW);
            self.condition.notify_one();
        }
    }

    fn deregister(&self, pool: &Arc<BlockPool>) {
        lock(&self.state).pending.retain(|pending| !Arc::ptr_eq(pending, pool));
    }

    fn request_prepared_chunk(&self) {
        lock(&self.state).chunk_requested = true;
        self.condition.notify_one();
    }

    fn run(&self) {
        loop {
            let (snapshot, chunk_requested) = self.wait_for_work();
            if chunk_requested {
                region().prepare_chunk();
            }
            for pool in snapshot {
                pool.reclaim(Reclamation::Background);
            }
        }
    }

    /// Waits for the next batch without delaying requests to prepare a chunk for allocation.
    fn wait_for_work(&self) -> (Vec<Arc<BlockPool>>, bool) {
        let mut state = lock(&self.state);
        loop {
            if state.decommit_at.is_some_and(|deadline| deadline <= Instant::now()) {
                state.decommit_at = None;
                return (
                    core::mem::take(&mut state.pending),
                    core::mem::take(&mut state.chunk_requested),
                );
            }
            if core::mem::take(&mut state.chunk_requested) {
                return (Vec::new(), true);
            }
            state = if let Some(deadline) = state.decommit_at {
                self.condition
                    .wait_timeout(state, deadline.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0
            } else {
                self.condition
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            };
        }
    }
}

/// How many bytes of address space the process has (see `ak::address_space_size()`).
#[unsafe(no_mangle)]
pub extern "C" fn rust_gc_address_space_size() -> usize {
    ak::address_space_size()
}

/// Takes the heap region that C++ reserved at `base`, whose first and last chunks are `first_chunk_offset` and
/// `last_chunk_offset` bytes into it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_gc_heap_region_init(base: *mut u8, first_chunk_offset: usize, last_chunk_offset: usize) {
    abort_on_panic(|| {
        // NB: The collector keeps the addresses of blocks and cells as integers, and compresses them, so this exposes
        //     the provenance of the region, which turning them back into pointers picks up with
        //     with_exposed_provenance().
        let base = base.expose_provenance();
        assert!(base.is_multiple_of(CHUNK_SIZE) && first_chunk_offset.is_multiple_of(CHUNK_SIZE));
        let region = Region {
            base,
            last_chunk_offset,
            chunks: Mutex::new(Chunks {
                next_chunk_offset: first_chunk_offset,
                prepared_chunk: None,
                next_unused_block: 0,
                unused_blocks_end: 0,
                leftover_blocks: Vec::new(),
            }),
        };
        assert!(REGION.set(region).is_ok(), "the heap region is set up once");
    });
}

/// The end of the part of the region that chunks were committed from so far. No block starts at or above it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_gc_heap_region_committed_end() -> usize {
    abort_on_panic(|| region().committed_end())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_gc_block_pool_create() -> *const BlockPool {
    Arc::into_raw(Arc::new(BlockPool {
        state: Mutex::new(PoolState::default()),
        reclamation: Mutex::new(()),
    }))
}

/// # Safety
///
/// `pool` must come from rust_gc_block_pool_create(), and nothing may use it after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_destroy(pool: *const BlockPool) {
    abort_on_panic(|| {
        // SAFETY: The caller passes a pool from rust_gc_block_pool_create(), whose reference this takes back.
        let pool = unsafe { Arc::from_raw(pool) };
        // NB: The worker keeps its own reference while it looks at the pool, which it drops once its blocks are done.
        if let Some(worker) = DecommitWorker::the_if_started() {
            worker.deregister(&pool);
        }
    });
}

/// Puts a block back into the pool it came from, see rust_gc_block_pool_deallocate_block().
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create(), and `block` a block it handed out that nothing uses.
pub(crate) unsafe fn deallocate_block_of(pool: *const BlockPool, block: usize, defer_decommit: bool) {
    // SAFETY: The caller passes a live pool, whose reference count the Arc it came from keeps up.
    let pool = core::mem::ManuallyDrop::new(unsafe { Arc::from_raw(pool) });
    pool.shrink_run(block, 1, 0, defer_decommit);
}

/// Puts all but the first `keep` blocks of a run back into the pool it came from.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create(), and the run one that it handed out.
/// Nothing may still use the blocks being returned.
pub(crate) unsafe fn shrink_run_of(
    pool: *const BlockPool,
    start: usize,
    blocks: usize,
    keep: usize,
    defer_decommit: bool,
) {
    // SAFETY: The caller passes a live pool, whose reference count the Arc it came from keeps up.
    let pool = core::mem::ManuallyDrop::new(unsafe { Arc::from_raw(pool) });
    pool.shrink_run(start, blocks, keep, defer_decommit);
}

/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create().
unsafe fn pool_from<'a>(pool: *const BlockPool) -> &'a BlockPool {
    // SAFETY: The caller passes a live pool.
    unsafe { &*pool }
}

/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_allocate_block(pool: *const BlockPool) -> *mut u8 {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { pool_from(pool) }.allocate_block() as *mut u8)
}

/// Puts a block that `pool` handed out back into it. Unless `defer_decommit` is false, the decommit worker discards its
/// pages after a short window for reuse.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create(), and `block` a block it handed out that nothing uses.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_deallocate_block(
    pool: *const BlockPool,
    block: *mut u8,
    defer_decommit: bool,
) {
    abort_on_panic(|| {
        assert!(!block.is_null());
        // SAFETY: Forwarded from the caller.
        unsafe { deallocate_block_of(pool, block as usize, defer_decommit) };
    });
}

/// How many blocks of the pool are free after the decommit worker looked at them.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_block_count(pool: *const BlockPool) -> usize {
    abort_on_panic(|| {
        // SAFETY: Forwarded from the caller.
        let state = lock(&unsafe { pool_from(pool) }.state);
        state.blocks.block_count() + state.returned_blocks.block_count()
    })
}

/// Gives the pages of the pool's free blocks back to the system right away.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_return_freed_blocks_to_system(pool: *const BlockPool) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { pool_from(pool) }.return_freed_blocks_to_system());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reclaims_a_page_whose_blocks_were_freed_in_different_batches() {
        let page_size = 4 * BLOCK_SIZE;
        let run = |start: usize, blocks| Run {
            start: start * BLOCK_SIZE,
            blocks,
        };
        let mut state = PoolState {
            joins_runs: true,
            ..PoolState::default()
        };
        // Only the two middle blocks of the second page are newly free.
        state.blocks.add(run(0, 5), true);
        state.returned_blocks.add(run(7, 5), true);
        state.freshly_freed.add(run(5, 2), true);
        let runs = state.take_for_reclamation(Reclamation::Background, page_size);
        assert_eq!(runs, [run(4, 4)]);
        assert_eq!(state.blocks.take_all(), [run(0, 4)]);
        assert_eq!(state.returned_blocks.take_all(), [run(8, 4)]);

        // A live block between free ones still prevents that page from being discarded.
        state.blocks.add(run(4, 1), true);
        state.freshly_freed.add(run(5, 1), true);
        state.blocks.add(run(7, 1), true);
        assert_eq!(
            state.take_for_reclamation(Reclamation::Background, page_size),
            [run(4, 2)]
        );
        assert_eq!(state.blocks.take_all(), [run(7, 1)]);
    }

    #[test]
    fn discards_adjacent_blocks_together_but_leaves_the_runs_separate() {
        let run = |start: usize, blocks| Run {
            start: start * BLOCK_SIZE,
            blocks,
        };
        let mut runs = [run(7, 1), run(2, 1), run(4, 2), run(1, 1), run(6, 1)];
        let mut ranges = Vec::new();
        for_each_contiguous_range(&mut runs, |range| ranges.push(range));
        assert_eq!(ranges, [run(1, 2), run(4, 4)]);
        assert_eq!(runs, [run(1, 1), run(2, 1), run(4, 2), run(6, 1), run(7, 1)]);
    }

    #[test]
    fn extending_a_run_only_takes_adjacent_free_blocks() {
        let mut runs = FreeRuns::default();
        runs.add(
            Run {
                start: BLOCK_SIZE,
                blocks: 2,
            },
            true,
        );
        runs.add(
            Run {
                start: 5 * BLOCK_SIZE,
                blocks: 4,
            },
            true,
        );
        assert_eq!(runs.take(3, Some(BLOCK_SIZE)), None);
        assert_eq!(runs.take(2, Some(4 * BLOCK_SIZE)), None);
        assert_eq!(runs.take(2, Some(5 * BLOCK_SIZE)), Some(5 * BLOCK_SIZE));
        assert_eq!(runs.take(2, None), Some(BLOCK_SIZE));
        assert_eq!(runs.take(2, None), Some(7 * BLOCK_SIZE));
        assert!(runs.is_empty());
    }
}
