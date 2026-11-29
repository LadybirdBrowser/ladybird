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
use core::sync::atomic::{AtomicU64, Ordering};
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

/// How long a block whose pages were discarded can sit unused before its pages go back for real. This is longer than
/// most heaps take between collections, so that blocks they reuse keep skipping the page faults. And as the collections
/// of every heap drive the decommit worker, it keeps a busy heap from making the blocks of a slower one look cold.
static COLD_BLOCK_AGE_IN_MILLISECONDS: AtomicU64 = AtomicU64::new(5000);

fn cold_block_age() -> Duration {
    Duration::from_millis(COLD_BLOCK_AGE_IN_MILLISECONDS.load(Ordering::Relaxed))
}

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

    /// Takes the next chunk, committed and with its pages marked reusable, as the one that unused blocks come from.
    fn take_next_chunk(&self, chunks: &mut Chunks) -> usize {
        let chunk = match chunks.prepared_chunk.take() {
            Some(chunk) => chunk,
            None => self.commit_next_chunk(chunks),
        };
        // SAFETY: The chunk was just committed, and nothing uses it yet.
        unsafe { os::mark_reusable(block_pointer(chunk), CHUNK_SIZE) };
        sanitizer::poison(chunk, CHUNK_SIZE);
        chunk
    }

    /// Takes `count` blocks in a row that were never used.
    fn take_unused_run(&self, count: usize) -> usize {
        assert!(count > 0);
        let run;
        let mut took_chunk = false;
        {
            let mut chunks = lock(&self.chunks);
            if count == 1
                && let Some(block) = chunks.leftover_blocks.pop()
            {
                return block;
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
        run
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

/// The free runs of a pool. A pool of single blocks keeps them in a stack, so it takes and gives back blocks in
/// constant time. A pool of large cells keeps its runs by address, to join each with the runs right before and after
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

    /// Takes a run of `count` blocks, splitting the shortest run that is long enough, and keeps the rest of it.
    fn take(&mut self, count: usize) -> Option<usize> {
        if count == 1
            && let Some(block) = self.single_blocks.pop()
        {
            return Some(block);
        }
        let &(blocks, start) = self.by_length.range((count, 0)..).next()?;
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
    /// Blocks whose pages went back for real, as their heap went away or they stayed unused for long. They are the last
    /// ones to reuse, as their pages have to be faulted in again.
    returned_blocks: FreeRuns,
    /// Blocks that were freed but not discarded yet. They are the first ones to reuse, with no system call at all.
    freshly_freed: FreeRuns,
    /// Whether the pool is one of large cells, which hands out runs of several blocks, and joins its free runs when
    /// they are next to each other. See join_runs().
    joins_runs: bool,
    /// Whether the pool is on the decommit worker's list.
    in_decommit_registry: bool,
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
        let (run, needs_reuse) = {
            let mut state = lock(&self.state);
            debug_assert!(
                count == 1 || state.joins_runs,
                "only pools of large cells hand out runs"
            );
            if let Some(run) = state.freshly_freed.take(count) {
                (Some(run), false)
            } else if let Some(run) = state.blocks.take(count) {
                (Some(run), true)
            } else {
                (state.returned_blocks.take(count), true)
            }
        };
        let run = run.unwrap_or_else(|| region().take_unused_run(count));
        let size = count * BLOCK_SIZE;
        sanitizer::unpoison(run, size);
        sanitizer::register_root_region(run, size);
        if needs_reuse {
            // SAFETY: The blocks are committed, and were discarded or are part of a chunk that was marked reusable.
            unsafe { os::reuse(block_pointer(run), size) };
        }
        run
    }

    fn deallocate_run(self: &Arc<Self>, start: usize, blocks: usize, defer_decommit: bool) {
        let run = Run { start, blocks };
        sanitizer::poison(start, run.size());
        sanitizer::unregister_root_region(start, run.size());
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
        let runs = {
            let mut state = lock(&self.state);
            let mut runs = state.freshly_freed.take_all();
            // NB: Discarded pages stay in the process until the system runs short of memory.
            if cfg!(any(target_os = "linux", target_os = "android")) {
                runs.extend(state.blocks.take_all());
            }
            runs
        };
        for &run in &runs {
            // SAFETY: The blocks are free, so nothing needs their contents.
            unsafe { os::return_to_system(block_pointer(run.start), run.size()) };
        }
        let mut state = lock(&self.state);
        let join = state.joins_runs;
        for run in runs {
            state.returned_blocks.add(run, join);
        }
    }
}

/// The thread that gives the pages of freed blocks back to the system, and prepares the next chunk.
struct DecommitWorker {
    state: Mutex<WorkerState>,
    condition: Condvar,
}

struct WorkerState {
    pending: Vec<Arc<BlockPool>>,
    kicked: bool,
    chunk_requested: bool,
    last_return_of_cold_blocks: Instant,
}

static DECOMMIT_WORKER: OnceLock<&'static DecommitWorker> = OnceLock::new();

impl DecommitWorker {
    fn the() -> &'static DecommitWorker {
        DECOMMIT_WORKER.get_or_init(|| {
            let worker: &'static DecommitWorker = Box::leak(Box::new(DecommitWorker {
                state: Mutex::new(WorkerState {
                    pending: Vec::new(),
                    kicked: false,
                    chunk_requested: false,
                    last_return_of_cold_blocks: Instant::now(),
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
        lock(&self.state).pending.push(pool);
    }

    fn deregister(&self, pool: &Arc<BlockPool>) {
        lock(&self.state).pending.retain(|pending| !Arc::ptr_eq(pending, pool));
    }

    fn kick(&self) {
        lock(&self.state).kicked = true;
        self.condition.notify_one();
    }

    fn request_prepared_chunk(&self) {
        lock(&self.state).chunk_requested = true;
        self.condition.notify_one();
    }

    fn run(&self) {
        loop {
            let mut snapshot = Vec::new();
            let chunk_requested;
            {
                let mut state = lock(&self.state);
                while !state.kicked && !state.chunk_requested {
                    // NB: Collections may never come again, and what is on the list must not wait for one. Each block
                    //     only takes a few rounds of this, after which the list is empty and this thread sleeps for
                    //     good.
                    if state.pending.is_empty() {
                        state = self
                            .condition
                            .wait(state)
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                    } else {
                        let (next_state, timeout) = self
                            .condition
                            .wait_timeout(state, cold_block_age())
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state = next_state;
                        if timeout.timed_out() {
                            state.kicked = true;
                        }
                    }
                }
                chunk_requested = core::mem::replace(&mut state.chunk_requested, false);
                if core::mem::replace(&mut state.kicked, false) {
                    snapshot = core::mem::take(&mut state.pending);
                }
            }

            if chunk_requested {
                region().prepare_chunk();
            }
            if snapshot.is_empty() {
                continue;
            }

            // NB: Give the thread that kicked this, typically at the end of a sweep, some room before this takes CPU
            //     time and system calls.
            std::thread::sleep(Duration::from_millis(50));

            let return_cold_blocks = {
                let mut state = lock(&self.state);
                let now = Instant::now();
                if now.duration_since(state.last_return_of_cold_blocks) >= cold_block_age() {
                    state.last_return_of_cold_blocks = now;
                    true
                } else {
                    false
                }
            };
            for pool in snapshot {
                self.process_one(pool, return_cold_blocks);
            }
        }
    }

    fn process_one(&self, pool: Arc<BlockPool>, return_cold_blocks: bool) {
        let (to_process, cold_blocks) = {
            let mut state = lock(&pool.state);
            state.in_decommit_registry = false;
            let to_process = state.freshly_freed.take_all();
            // NB: Blocks whose pages were discarded stay in the process until the system runs short of memory, and
            //     only their own type can reuse them. What that type did not reuse since the last time will likely
            //     stay unused.
            let cold_blocks = if cfg!(any(target_os = "linux", target_os = "android")) && return_cold_blocks {
                state.blocks.take_all()
            } else {
                Vec::new()
            };
            (to_process, cold_blocks)
        };

        // NB: The system calls happen outside the pool's lock, so that its heaps can go on allocating and freeing, and
        //     this yields now and then to leave the kernel's memory management to others as well.
        const BATCH: usize = 64;
        for (index, &run) in to_process.iter().enumerate() {
            // SAFETY: The blocks are free, so nothing needs their contents.
            unsafe { os::discard(block_pointer(run.start), run.size()) };
            if (index + 1) % BATCH == 0 {
                std::thread::yield_now();
            }
        }
        for (index, &run) in cold_blocks.iter().enumerate() {
            // SAFETY: As above.
            unsafe { os::return_to_system(block_pointer(run.start), run.size()) };
            if (index + 1) % BATCH == 0 {
                std::thread::yield_now();
            }
        }

        let needs_registering = {
            let mut state = lock(&pool.state);
            let join = state.joins_runs;
            for run in to_process {
                state.blocks.add(run, join);
            }
            for run in cold_blocks {
                state.returned_blocks.add(run, join);
            }
            // NB: So a pool is only on the list while it has blocks to look at, however many pools there are.
            cfg!(any(target_os = "linux", target_os = "android"))
                && !state.blocks.is_empty()
                && !core::mem::replace(&mut state.in_decommit_registry, true)
        };
        if needs_registering {
            self.register_pending(pool);
        }
    }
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
    pool.deallocate_run(block, 1, defer_decommit);
}

/// Puts a run of `blocks` blocks back into the pool it came from.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create(), and the run one that it handed out that nothing uses.
pub(crate) unsafe fn deallocate_run_of(pool: *const BlockPool, start: usize, blocks: usize, defer_decommit: bool) {
    // SAFETY: The caller passes a live pool, whose reference count the Arc it came from keeps up.
    let pool = core::mem::ManuallyDrop::new(unsafe { Arc::from_raw(pool) });
    pool.deallocate_run(start, blocks, defer_decommit);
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
/// pages after its next kick, if the block is not used again before.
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

/// How many blocks of the pool had their pages go back to the system for real.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_returned_block_count(pool: *const BlockPool) -> usize {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| lock(&unsafe { pool_from(pool) }.state).returned_blocks.block_count())
}

/// Gives the pages of the pool's free blocks back to the system right away, rather than leaving them for the system to
/// take when it runs short of memory. For a heap that went away, whose blocks may never be used again.
///
/// # Safety
///
/// `pool` must be a live pool from rust_gc_block_pool_create().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_block_pool_return_freed_blocks_to_system(pool: *const BlockPool) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { pool_from(pool) }.return_freed_blocks_to_system());
}

/// Wakes the decommit worker, starting it if it is not running yet, so that it discards the blocks freed since.
#[unsafe(no_mangle)]
pub extern "C" fn rust_gc_wake_decommit_worker() {
    abort_on_panic(|| DecommitWorker::the().kick());
}

/// Sets how long a block can sit unused before its pages go back to the system, and returns the age it replaces.
#[unsafe(no_mangle)]
pub extern "C" fn rust_gc_set_cold_block_age_in_milliseconds(milliseconds: u64) -> u64 {
    COLD_BLOCK_AGE_IN_MILLISECONDS.swap(milliseconds, Ordering::Relaxed)
}
