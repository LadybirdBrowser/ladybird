/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cell allocators of a heap, one for each type of cell, and the sweep of their blocks.
//!
//! Which cells of a block are free is in the allocated bitmap of the block's descriptor, never in the cells. An
//! allocator hands out a run of free cells, or a batch of their addresses when there are only short runs. It sets
//! their bits, and gives the code that allocates (C++, LibJS's Rust code and the JIT) a cursor and an end to bump
//! through, see LocalFreeCells. Whatever is left when a collection starts goes back to the block.
//!
//! A collection promotes the cells that survive it in place, by leaving their mark bits set. The next collection
//! can then stop at them and sweep just the blocks that handed out cells since. A block can hold both generations:
//! reusing holes in old blocks costs neither a barrier on allocation nor a separate nursery.
//!
//! Sweeping a block frees the cells that are allocated and not marked. Freeing a cell runs its destructor, which may
//! allocate cells and sweep other blocks, so nothing here keeps a borrow of the allocator's lists, or a reference into
//! a descriptor, across a call into C++.

use core::cell::RefCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::collections::HashMap;

use crate::bitmap::{self, CellBits};
use crate::block::{
    BLOCK_KIND_CELLS, BLOCK_KIND_LARGE_CELL_HEAD, BLOCK_KIND_LARGE_CELL_TAIL, BLOCK_SIZE, BlockDescriptor, CARD_SHIFT,
    CARD_SIZE, CARDS_PER_BLOCK, CELL_BITMAP_WORDS, MIN_CELL_SIZE, descriptor_table, rust_gc_card_table,
};
use crate::block_pool::{self, BlockPool};
use crate::identity_hash::{forget_identity_hash, has_cells_moved_since_hashed, has_moved_since_hashed};
use crate::rust_panic::abort_on_panic;
use crate::sanitizer;

/// The free cells that code allocates from without calling into the allocator. C++ CellAllocator keeps these
/// words and gc_get_layout describes them to LibJS and the JIT. A stride of one word (smaller than any cell)
/// means the cursor advances through an array of addresses outside the heap region, otherwise through cells.
#[repr(C)]
pub struct LocalFreeCells {
    pub cursor: usize,
    pub end: usize,
    pub stride: usize,
}

const _: () = assert!(MIN_CELL_SIZE > size_of::<usize>());

impl LocalFreeCells {
    fn take(&mut self) -> Option<usize> {
        if self.cursor == self.end {
            return None;
        }
        let current = self.cursor;
        self.cursor += self.stride;
        Some(if self.stride == size_of::<usize>() {
            // SAFETY: take_batch() keeps the addresses in the allocator until this batch is used up or returned.
            unsafe { core::ptr::with_exposed_provenance::<usize>(current).read() }
        } else {
            current
        })
    }
}

/// Fills in the header of a block that is about to hold cells.
pub type InitializeBlock = unsafe extern "C" fn(context: *mut c_void, block: *mut c_void);

/// Runs the destructor of a cell.
type DestroyCell = unsafe extern "C" fn(cell: *mut c_void);

/// What an allocator needs to know about its heap and its type of cell.
#[repr(C)]
pub struct AllocatorConfig {
    pub heap_region_base: usize,
    pub heap: *mut c_void,
    pub type_info: *const c_void,
    pub pool: *const BlockPool,
    pub local: *mut LocalFreeCells,
    /// How far into a block its first cell is.
    pub cells_offset: u32,
    pub cell_size: u32,
    pub traced_on_owner_thread_only: bool,
    pub movable: bool,
    /// Whether stores into cells dirty their cards. If not, a minor collection visits all the old cells.
    pub has_write_barriers: bool,
    /// The cells have an external_memory_size callback and dirty their cards whenever its result changes.
    pub cache_external_memory_size: bool,
    /// For cells that hold an array of NaN-boxed values, its byte offset. A minor collection visits only the
    /// values on dirty cards. Zero for every other cell.
    pub values_offset: u32,
    /// Whether the allocator hands out large cells, each of its own size in blocks of its own, rather than cells of
    /// cell_size, which is then the smallest size of its cells. See allocate_large().
    pub large: bool,
    /// What the callbacks get, which is C++'s `CellAllocator`.
    pub context: *mut c_void,
    pub initialize_block: InitializeBlock,
    /// The heap's count of the sweeps that are running destructors, during which it starts no collection.
    pub block_sweeps_in_progress: *mut usize,
}

/// What sweeping blocks did, which the sweeps add to what the caller passes in.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepStats {
    pub swept_blocks: usize,
    pub freed_blocks: usize,
    pub collected_cells: usize,
    pub live_cells: usize,
    pub collected_bytes: usize,
    pub live_bytes: usize,
}

pub struct Allocator {
    config: AllocatorConfig,
    /// The destructor that freeing a cell must run, if the cells have one.
    destroy_cell: Option<DestroyCell>,
    cell_count: usize,
    first_cell_index: usize,
    cell_index_magic: u32,
    lists: RefCell<Lists>,
    /// How many bytes the blocks of the allocator take, which a large cell counts all of its blocks for.
    block_bytes: core::cell::Cell<usize>,
}

#[derive(Default)]
struct Lists {
    /// Every block of the allocator, at the list index in its descriptor.
    blocks: Vec<usize>,
    /// The blocks that have free cells and are swept, the last one first.
    usable: Vec<usize>,
    /// The blocks that have handed out cells since the last collection, once each.
    young: Vec<usize>,
    /// The blocks the incremental sweep has yet to sweep.
    pending_sweep: Vec<usize>,
    /// The few cells allocated in blocks still pending sweep. Their marks protect them from that sweep only.
    allocated_during_sweep: Vec<usize>,
    /// The block the local free cells come from, or 0.
    local_block: usize,
    /// Storage for a batch of free cells from a fragmented block. Only allocated on first use.
    free_cell_addresses: Vec<usize>,
    /// The cells of the blocks that a collection could not empty because of pins, see BlockDescriptor::kept_by_pins.
    kept_by_pins: HashMap<usize, CellBits>,
}

#[derive(Default)]
pub(crate) struct RememberedBytes {
    /// Old cells that marking will count again.
    pub cells: usize,
    /// External memory of old cells marking will not visit.
    pub external: usize,
}

/// A word of survivor bits, saved before marking so the markers can trace old cells on dirty cards
/// even after they have started marking young cells in the same block.
pub(crate) struct RememberedCells {
    first: usize,
    stride: usize,
    mask: u64,
}

impl RememberedCells {
    pub(crate) fn cell_count(&self) -> usize {
        self.mask.count_ones() as usize
    }

    pub(crate) fn visit(&self, mut visit: impl FnMut(usize)) {
        let mut bits = self.mask;
        while bits != 0 {
            visit(self.first + bits.trailing_zeros() as usize * self.stride);
            bits &= bits - 1;
        }
    }
}

/// Where C++ `CellTypeInfo` keeps its destroy function, which CellAllocator.cpp asserts.
const TYPE_INFO_DESTROY_OFFSET: usize = 32;

/// Where C++ `Cell` keeps its state and the values it has, which CAPI.cpp asserts.
pub const CELL_STATE_OFFSET: usize = 9;
pub const CELL_STATE_LIVE: u8 = 0;
pub const CELL_STATE_DEAD: u8 = 1;

/// The destructor of the cells of the type that `type_info` describes, if they have one.
fn destructor_of_type(type_info: *const c_void) -> Option<DestroyCell> {
    // SAFETY: A type info outlives the allocators of its type, and has a function pointer or null at this offset.
    unsafe {
        type_info
            .cast::<u8>()
            .add(TYPE_INFO_DESTROY_OFFSET)
            .cast::<Option<DestroyCell>>()
            .read()
    }
}

/// Runs `destroy_cell`, if any, on the cell at `cell`, which must be live, and marks it dead.
///
/// # Safety
///
/// `cell` must be an allocated cell of `cell_size` bytes that nothing uses any more, and `destroy_cell` the destructor of
/// its type, or None if the cell moved or its type has none.
unsafe fn free_cell(cell: usize, cell_size: usize, destroy_cell: Option<DestroyCell>) {
    // NB: Cells are in the heap region, whose provenance rust_gc_heap_region_init() exposed.
    let state = core::ptr::with_exposed_provenance_mut::<u8>(cell + CELL_STATE_OFFSET);
    // SAFETY: The caller passes an allocated cell, whose header has the state byte, and the destructor of its type.
    unsafe {
        // NB: Check this before the destructor runs, so that no cell is ever destroyed twice.
        assert_eq!(state.read(), CELL_STATE_LIVE, "a cell dies once");
        if let Some(destroy_cell) = destroy_cell {
            destroy_cell(core::ptr::with_exposed_provenance_mut(cell));
        }
        state.write(CELL_STATE_DEAD);
    }
    // NB: The header of a free cell, where its state is, stays accessible.
    sanitizer::poison(cell + MIN_CELL_SIZE, cell_size - MIN_CELL_SIZE);
}

/// Takes the dirty cards in address order. Most blocks of the old generation have had no stores at all.
fn for_each_dirty_card(cards: &mut [u8], mut visit: impl FnMut(usize)) {
    const _: () = assert!(CARDS_PER_BLOCK.is_multiple_of(8));
    for (group, bytes) in cards.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mut bits = u64::from_le_bytes(*bytes);
        if bits == 0 {
            continue;
        }
        *bytes = [0; 8];
        while bits != 0 {
            let index = bits.trailing_zeros() as usize / 8;
            visit(group * 8 + index);
            bits &= !(0xff << (index * 8));
        }
    }
}

enum Next {
    Sweep(usize),
    Take(usize),
    TakeOneFromPending(usize),
    Create,
}

impl Allocator {
    fn new(config: AllocatorConfig) -> Allocator {
        let cell_size = config.cell_size as usize;
        assert!((MIN_CELL_SIZE..BLOCK_SIZE).contains(&cell_size));
        if config.values_offset != 0 {
            assert!(config.has_write_barriers);
            assert!(config.values_offset.is_multiple_of(8));
            // A large allocator's minimum size can be just the header. Each allocation adds its own array.
            assert!(
                config.values_offset < config.cell_size || (config.large && config.values_offset == config.cell_size)
            );
        }
        if config.large {
            assert!(!config.movable, "large cells never move");
            // SAFETY: The pool outlives every allocator that takes blocks from it.
            unsafe { &*config.pool }.join_runs();
            // NB: A large cell is the only cell of its first block, and its index there is 0: a magic of 0 gives every
            //     address in the block that index.
            return Allocator {
                destroy_cell: destructor_of_type(config.type_info),
                first_cell_index: 0,
                cell_count: 1,
                cell_index_magic: 0,
                config,
                lists: RefCell::new(Lists::default()),
                block_bytes: core::cell::Cell::new(0),
            };
        }
        let cell_count = (BLOCK_SIZE - config.cells_offset as usize) / cell_size;
        let cell_index_magic = (1u64 << 32).div_ceil(cell_size as u64);
        Allocator {
            destroy_cell: destructor_of_type(config.type_info),
            first_cell_index: config.cells_offset as usize / cell_size,
            cell_count,
            cell_index_magic: cell_index_magic as u32,
            config,
            lists: RefCell::new(Lists::default()),
            block_bytes: core::cell::Cell::new(0),
        }
    }

    /// The descriptor of `block`. Other threads only ever read its heap, atomically, so the thread that owns the heap
    /// writes the rest through this pointer, never through a reference to the whole descriptor.
    fn descriptor(&self, block: usize) -> *mut BlockDescriptor {
        // SAFETY: Every block of the allocator is in the region, whose table has a descriptor for each block.
        unsafe {
            descriptor_table()
                .add((block - self.config.heap_region_base) / BLOCK_SIZE)
                .as_ptr()
        }
    }

    #[allow(clippy::mut_from_ref)]
    fn allocated(&self, block: usize) -> &mut CellBits {
        // SAFETY: Only the thread that owns the heap accesses the allocated bits, and none of the callers keeps the
        //         reference past a call that could access them again.
        unsafe { &mut (*self.descriptor(block)).allocated }
    }

    fn mark_word(&self, block: usize, word: usize) -> &AtomicU64 {
        // SAFETY: The block is one of this allocator's, whose descriptor only this thread writes to, but for the mark
        //         bits, which are atomic.
        unsafe { &*self.descriptor(block) }.mark_word(word)
    }

    fn cells(&self) -> (usize, usize) {
        (self.first_cell_index, self.first_cell_index + self.cell_count)
    }

    fn cell_address(&self, block: usize, index: usize) -> usize {
        block + self.config.cells_offset as usize + (index - self.first_cell_index) * self.config.cell_size as usize
    }

    fn cell_index(&self, cell: usize) -> usize {
        (((cell & (BLOCK_SIZE - 1)) as u64 * u64::from(self.cell_index_magic)) >> 32) as usize
    }

    fn has_free_cells(&self, block: usize) -> bool {
        bitmap::count(self.allocated(block)) < self.cell_count
    }

    fn create_block(&self) -> usize {
        assert!(
            !self.config.large,
            "the blocks of large cells are created by allocate_large()"
        );
        self.create_run(1, self.config.cell_size)
    }

    /// Takes `blocks` blocks in a row and sets them up as a block of cells of `cell_size`, or as a large cell of that
    /// size if the allocator is for large cells.
    fn create_run(&self, blocks: usize, cell_size: u32) -> usize {
        // SAFETY: The pool outlives every allocator that takes blocks from it.
        let block = unsafe { &*self.config.pool }.allocate_run(blocks);
        let descriptor = self.descriptor(block);
        self.initialize_tails(block, 1, blocks);
        let kind = if self.config.large {
            BLOCK_KIND_LARGE_CELL_HEAD
        } else {
            BLOCK_KIND_CELLS
        };
        // SAFETY: The block is not anyone's, so nothing else accesses its descriptor but markers of other heaps, which
        //         only read its heap atomically, and see this one only after the descriptor is filled in.
        unsafe {
            (*descriptor).type_info = self.config.type_info;
            (*descriptor).cell_size = cell_size;
            AtomicU32::from_ptr(&raw mut (*descriptor).run_blocks_or_head_distance)
                .store(blocks as u32, Ordering::Relaxed);
            core::sync::atomic::AtomicU8::from_ptr(&raw mut (*descriptor).kind).store(kind, Ordering::Relaxed);
            (*descriptor).cell_index_magic = self.cell_index_magic;
            (*descriptor).traced_on_owner_thread_only = self.config.traced_on_owner_thread_only;
            (*descriptor).is_value_storage = self.config.values_offset != 0;
            (*descriptor).cache_external_memory_size = self.config.cache_external_memory_size;
            (*descriptor).movable = self.config.movable;
            (*descriptor).kept_by_pins = false;
            (*descriptor).cell_count = self.cell_count as u16;
            (*descriptor).first_cell_index = u8::try_from(self.first_cell_index).unwrap();
            (*descriptor).pending_sweep = false;
            (*descriptor).has_young_cells = false;
            (*descriptor).usable = false;
            AtomicPtr::from_ptr(&raw mut (*descriptor).evacuation).store(core::ptr::null_mut(), Ordering::Relaxed);
            (*descriptor).allocated = [0; CELL_BITMAP_WORDS];
            (*descriptor).clear_marks();
        }
        // SAFETY: The block is ours now, and its header is for C++ to fill in.
        unsafe { (self.config.initialize_block)(self.config.context, block as *mut c_void) };
        // NB: Markers of other heaps read the heap of any block their cells point into, to leave it alone if it is not
        //     theirs.
        // SAFETY: As above.
        unsafe { AtomicPtr::from_ptr(&raw mut (*descriptor).heap).store(self.config.heap, Ordering::Release) };

        let mut lists = self.lists.borrow_mut();
        // SAFETY: As above.
        unsafe { (*descriptor).list_index = lists.blocks.len() as u32 };
        lists.blocks.push(block);
        self.block_bytes.set(self.block_bytes.get() + blocks * BLOCK_SIZE);
        block
    }

    fn initialize_tails(&self, block: usize, first: usize, blocks: usize) {
        for distance in first..blocks {
            let tail = self.descriptor(block + distance * BLOCK_SIZE);
            // SAFETY: The blocks are not anyone's, so nothing else writes their descriptors. Conservative scans of other
            //         heaps may read the kind and the distance, which are written atomically.
            unsafe {
                debug_assert!((*tail).heap.is_null());
                AtomicU32::from_ptr(&raw mut (*tail).run_blocks_or_head_distance)
                    .store(distance as u32, Ordering::Relaxed);
                core::sync::atomic::AtomicU8::from_ptr(&raw mut (*tail).kind)
                    .store(BLOCK_KIND_LARGE_CELL_TAIL, Ordering::Release);
            }
        }
    }

    fn blocks_for_large_cell(&self, size: usize) -> usize {
        assert!(self.config.large && size >= self.config.cell_size as usize);
        let bytes = (self.config.cells_offset as usize)
            .checked_add(size)
            .expect("a large cell fits the address space");
        // NB: When the size doesn't fit in the descriptor, remember_values() uses the end of the run.
        if self.config.values_offset != 0 && size >= u32::MAX as usize {
            assert!(bytes.is_multiple_of(BLOCK_SIZE));
        }
        bytes.div_ceil(BLOCK_SIZE)
    }

    /// Hands out a large cell of `size` bytes, in blocks of its own, which go back to the pool once it dies. Large cells
    /// never move and always start in fresh blocks, even when a sweep is in progress.
    fn allocate_large(&self, size: usize) -> usize {
        let blocks = self.blocks_for_large_cell(size);
        let block = self.create_run(blocks, u32::try_from(size).unwrap_or(u32::MAX));
        let cell = block + self.config.cells_offset as usize;
        sanitizer::poison(cell + size, block + blocks * BLOCK_SIZE - (cell + size));
        bitmap::set(self.allocated(block), 0);
        self.note_allocation(block);
        cell
    }

    /// Takes a large cell off the list of young or pending blocks in constant time. Nothing else shares
    /// the blocks of a large cell, so no allocation can add one back to the young list during a sweep.
    fn remove_large_block(&self, list: &mut Vec<usize>, block: usize) {
        // SAFETY: Only this thread writes the list indices of the allocator's blocks.
        let index = unsafe { (*self.descriptor(block)).large_list_index } as usize;
        assert_eq!(list.swap_remove(index), block);
        if let Some(&moved) = list.get(index) {
            // SAFETY: As above.
            unsafe { (*self.descriptor(moved)).large_list_index = index as u32 };
        }
    }

    /// The owner of a large storage cell has replaced it. Recycle the whole run without waiting for a sweep.
    fn free_large_storage(&self, cell: usize) {
        assert!(self.config.large);
        let block = cell & !(BLOCK_SIZE - 1);
        assert_eq!(cell, block + self.config.cells_offset as usize);
        let descriptor = self.descriptor(block);
        {
            let mut lists = self.lists.borrow_mut();
            // SAFETY: Only this thread changes the lists or the flags. The cell has no destructor.
            unsafe {
                if (*descriptor).pending_sweep {
                    self.remove_large_block(&mut lists.pending_sweep, block);
                    (*descriptor).pending_sweep = false;
                } else if (*descriptor).has_young_cells {
                    self.remove_large_block(&mut lists.young, block);
                    (*descriptor).has_young_cells = false;
                }
            }
        }
        self.release_block(block, true);
    }

    /// Resizes a cell that takes whole blocks, keeping its address and its generation. A size of zero
    /// releases the cell. Shrinking always succeeds.
    fn try_resize_large_storage(&self, cell: usize, size: usize) -> bool {
        if size == 0 {
            self.free_large_storage(cell);
            return true;
        }
        let blocks = self.blocks_for_large_cell(size);
        let block = cell & !(BLOCK_SIZE - 1);
        assert_eq!(cell, block + self.config.cells_offset as usize);
        let descriptor = self.descriptor(block);
        // SAFETY: Only this thread changes the size of the run.
        let old_blocks = unsafe { (*descriptor).run_blocks_or_head_distance as usize };
        if blocks > old_blocks {
            // SAFETY: The pool outlives the allocator and the run came from it.
            if !unsafe { &*self.config.pool }.try_grow_run(block, old_blocks, blocks) {
                return false;
            }
            self.initialize_tails(block, old_blocks, blocks);
        } else if blocks < old_blocks {
            self.release_tails(block, blocks);
            // SAFETY: The caller has stopped using the tail of the run.
            unsafe { block_pool::shrink_run_of(self.config.pool, block, old_blocks, blocks, true) };
        }
        // The pool handles whole blocks. On growth, make the old last block's padding accessible too.
        // SAFETY: Only this thread changes the size of the run.
        let old_size = unsafe { (*descriptor).cell_size };
        if old_size != u32::MAX && size > old_size as usize {
            let from = cell + old_size as usize;
            sanitizer::unpoison(from, (cell + size).min(block + old_blocks * BLOCK_SIZE) - from);
        }
        sanitizer::poison(cell + size, block + blocks * BLOCK_SIZE - (cell + size));
        // SAFETY: Only this thread writes the descriptor, and a collection cannot start during a resize.
        unsafe {
            AtomicU32::from_ptr(&raw mut (*descriptor).run_blocks_or_head_distance)
                .store(blocks as u32, Ordering::Relaxed);
            (*descriptor).cell_size = u32::try_from(size).unwrap_or(u32::MAX);
        }
        self.block_bytes
            .set(self.block_bytes.get() - old_blocks * BLOCK_SIZE + blocks * BLOCK_SIZE);
        true
    }

    /// Lets go of all but the first `keep` blocks of a run. Returns its original length.
    fn release_tails(&self, block: usize, keep: usize) -> usize {
        let descriptor = self.descriptor(block);
        // SAFETY: Only the thread that owns the heap writes the descriptors of its blocks.
        let blocks = unsafe { (*descriptor).run_blocks_or_head_distance } as usize;
        for distance in keep.max(1)..blocks {
            let tail = self.descriptor(block + distance * BLOCK_SIZE);
            // SAFETY: As in create_run().
            unsafe {
                core::sync::atomic::AtomicU8::from_ptr(&raw mut (*tail).kind)
                    .store(BLOCK_KIND_CELLS, Ordering::Release);
            }
        }
        if keep == 0 {
            // SAFETY: As above.
            unsafe {
                core::sync::atomic::AtomicU8::from_ptr(&raw mut (*descriptor).kind)
                    .store(BLOCK_KIND_CELLS, Ordering::Relaxed);
            }
        }
        blocks
    }

    /// Gives `block` back to the pool, with the later blocks of its run, and returns how many blocks went back.
    fn release_block(&self, block: usize, defer_decommit: bool) -> usize {
        let descriptor = self.descriptor(block);
        {
            let mut lists = self.lists.borrow_mut();
            // SAFETY: Only this thread writes the list indices of the allocator's blocks.
            let index = unsafe { (*descriptor).list_index } as usize;
            debug_assert_eq!(lists.blocks[index], block);
            lists.blocks.swap_remove(index);
            if let Some(&moved) = lists.blocks.get(index) {
                // SAFETY: As above.
                unsafe { (*self.descriptor(moved)).list_index = index as u32 };
            }
            lists.kept_by_pins.remove(&block);
            debug_assert!(lists.local_block != block);
        }
        // SAFETY: As in create_block().
        unsafe {
            debug_assert!(!(*descriptor).usable && !(*descriptor).pending_sweep);
            AtomicPtr::from_ptr(&raw mut (*descriptor).heap).store(core::ptr::null_mut(), Ordering::Release);
        }
        let blocks = self.release_tails(block, 0);
        self.block_bytes.set(self.block_bytes.get() - blocks * BLOCK_SIZE);
        // SAFETY: The blocks came from this pool, and nothing uses them any more.
        unsafe { block_pool::shrink_run_of(self.config.pool, block, blocks, 0, defer_decommit) };
        blocks
    }

    #[allow(clippy::mut_from_ref)]
    fn local(&self) -> &mut LocalFreeCells {
        // SAFETY: The local free cells outlive the allocator, and only the thread that owns the heap accesses them.
        unsafe { &mut *self.config.local }
    }

    /// Hands out a cell once the local free cells ran out: a cell of a new run, or a single cell if `single_cell` is
    /// set, or if the free cells left are in blocks that the incremental sweep has yet to sweep and `can_sweep` is not.
    fn allocate(&self, can_sweep: bool, single_cell: bool, stats: &mut SweepStats) -> usize {
        {
            let local = self.local();
            debug_assert!(local.cursor == local.end);
            *local = LocalFreeCells {
                cursor: 0,
                end: 0,
                stride: self.config.cell_size as usize,
            };
            self.lists.borrow_mut().local_block = 0;
        }
        loop {
            // NB: A destructor that a sweep below ran may have allocated a cell of this type, which took a new run.
            //     Its cells count as allocated, so they have to be handed out rather than dropped.
            let local = self.local();
            if let Some(cell) = local.take() {
                return cell;
            }
            let next = {
                let mut lists = self.lists.borrow_mut();
                if let Some(&block) = lists.usable.last() {
                    Next::Take(block)
                } else if can_sweep && let Some(block) = lists.pending_sweep.pop() {
                    Next::Sweep(block)
                } else if let Some(&block) = lists.pending_sweep.last()
                    && self.has_free_cells(block)
                {
                    Next::TakeOneFromPending(block)
                } else {
                    Next::Create
                }
            };
            match next {
                Next::Sweep(block) => self.sweep_block(block, true, stats),
                Next::Create => {
                    let block = self.create_block();
                    self.make_usable(block);
                }
                Next::TakeOneFromPending(block) => {
                    self.note_allocation(block);
                    let cell = self.take_one(block);
                    // NB: A deferral can prevent sweeping this block now. Keep the new cell through its pending
                    //     sweep, but leave it young for the next collection, like a cell from a swept block.
                    let index = self.cell_index(cell);
                    self.mark_word(block, index / 64)
                        .fetch_or(bitmap::bit(index), Ordering::Relaxed);
                    self.lists.borrow_mut().allocated_during_sweep.push(cell);
                    return cell;
                }
                Next::Take(block) => {
                    self.note_allocation(block);
                    if single_cell {
                        return self.take_one(block);
                    }
                    return self.take_run(block);
                }
            }
        }
    }

    /// A run, including cells handed out inline by the interpreter or JIT, only needs one entry for its block.
    fn note_allocation(&self, block: usize) {
        let descriptor = self.descriptor(block);
        // SAFETY: Only the thread that owns the heap accesses its blocks' flags.
        unsafe {
            if !(*descriptor).has_young_cells {
                (*descriptor).has_young_cells = true;
                let mut lists = self.lists.borrow_mut();
                if self.config.large {
                    (*descriptor).large_list_index = lists.young.len() as u32;
                }
                lists.young.push(block);
            }
        }
    }

    fn make_usable(&self, block: usize) {
        let descriptor = self.descriptor(block);
        // SAFETY: Only this thread accesses the flags of the allocator's blocks.
        unsafe {
            if !(*descriptor).usable {
                (*descriptor).usable = true;
                self.lists.borrow_mut().usable.push(block);
            }
        }
    }

    /// Takes `block` off the list of usable blocks once it has no free cells left.
    fn forget_usable_if_full(&self, block: usize) {
        if self.has_free_cells(block) {
            return;
        }
        let descriptor = self.descriptor(block);
        // SAFETY: As in make_usable().
        unsafe {
            if (*descriptor).usable {
                (*descriptor).usable = false;
                let mut lists = self.lists.borrow_mut();
                let index = lists
                    .usable
                    .iter()
                    .rposition(|&usable| usable == block)
                    .expect("a usable block is listed");
                lists.usable.remove(index);
            }
        }
    }

    fn take_one(&self, block: usize) -> usize {
        let (begin, end) = self.cells();
        let (index, _) = bitmap::first_clear_run(self.allocated(block), begin, end).expect("the block has a free cell");
        bitmap::set(self.allocated(block), index);
        self.forget_usable_if_full(block);
        self.cell_address(block, index)
    }

    fn take_run(&self, block: usize) -> usize {
        let (begin, end) = self.cells();
        let (first, run_end) =
            bitmap::first_clear_run(self.allocated(block), begin, end).expect("the block has a free cell");
        // Avoid coming back through the slow path for each small hole among survivors.
        if run_end - first < 8 && run_end < end {
            return self.take_batch(block, first, end);
        }
        bitmap::set_range(self.allocated(block), first, run_end);
        self.forget_usable_if_full(block);
        let cell = self.cell_address(block, first);
        let cell_size = self.config.cell_size as usize;
        let local = self.local();
        local.cursor = cell + cell_size;
        local.end = cell + (run_end - first) * cell_size;
        local.stride = cell_size;
        self.lists.borrow_mut().local_block = block;
        cell
    }

    /// Hand out several short runs at once. Keep the addresses in the allocator so that no
    /// allocation path has to follow links in the heap or write to the free cells.
    fn take_batch(&self, block: usize, first: usize, end: usize) -> usize {
        const BATCH_SIZE: usize = 64;
        let mut lists = self.lists.borrow_mut();
        lists.local_block = block;
        let cells = &mut lists.free_cell_addresses;
        cells.clear();
        cells.reserve(BATCH_SIZE);
        let allocated = self.allocated(block);
        for (word, bits) in allocated[..end.div_ceil(64)].iter_mut().enumerate().skip(first / 64) {
            let available = !*bits & bitmap::word_mask(word, first, end);
            let mut remaining = available;
            while remaining != 0 && cells.len() < BATCH_SIZE {
                let index = word * 64 + remaining.trailing_zeros() as usize;
                cells.push(self.cell_address(block, index));
                remaining &= remaining - 1;
            }
            *bits |= available ^ remaining;
            if cells.len() == BATCH_SIZE {
                break;
            }
        }

        let cell = cells[0];
        let start = cells.as_ptr().expose_provenance();
        let local = self.local();
        local.cursor = start + size_of::<usize>();
        local.end = start + cells.len() * size_of::<usize>();
        local.stride = size_of::<usize>();
        drop(lists);
        self.forget_usable_if_full(block);
        cell
    }

    /// Gives the local cells that were not handed out back to their block.
    fn give_back_local_free_cells(&self) {
        let block = core::mem::take(&mut self.lists.borrow_mut().local_block);
        let local = self.local();
        let (cursor, end) = (local.cursor, local.end);
        local.cursor = 0;
        local.end = 0;
        if block == 0 || cursor == end {
            return;
        }
        let count = (end - cursor) / local.stride;
        let allocated = self.allocated(block);
        if local.stride == size_of::<usize>() {
            let lists = self.lists.borrow();
            let cells = &lists.free_cell_addresses;
            for &cell in &cells[cells.len() - count..] {
                bitmap::clear(allocated, self.cell_index(cell));
            }
        } else {
            let first = self.cell_index(cursor);
            bitmap::clear_range(allocated, first, first + count);
        }
        self.make_usable(block);
    }

    /// Leaves the marks of exactly the old cells for a minor collection, or no marks for a full one. The previous
    /// sweep has finished, so every cell it protected is still allocated.
    fn prepare_for_marking(&self, minor: bool) {
        let mut lists = self.lists.borrow_mut();
        debug_assert!(lists.pending_sweep.is_empty());
        if minor {
            for cell in lists.allocated_during_sweep.drain(..) {
                let block = cell & !(BLOCK_SIZE - 1);
                let index = self.cell_index(cell);
                self.mark_word(block, index / 64)
                    .fetch_and(!bitmap::bit(index), Ordering::Relaxed);
            }
        } else {
            lists.allocated_during_sweep.clear();
            for &block in &lists.blocks {
                // SAFETY: Only the thread that owns the heap accesses the marks before marking starts.
                unsafe { (*self.descriptor(block)).clear_marks() };
                if self.config.has_write_barriers {
                    self.cards(block).fill(0);
                }
            }
        }
    }

    /// The cards of a block of this allocator, including any tail blocks of a large cell. Only the owner accesses
    /// them, before marking starts, with every store to the heap stopped.
    #[allow(clippy::mut_from_ref)]
    fn cards(&self, block: usize) -> &mut [u8] {
        let start = (block - self.config.heap_region_base) >> CARD_SHIFT;
        // SAFETY: The block owns the cards of its entire run, which were committed with its descriptors. The callers
        //         only borrow one block's cards at a time, and only while nothing else accesses them.
        unsafe {
            let count = (*self.descriptor(block)).run_blocks_or_head_distance as usize * CARDS_PER_BLOCK;
            ak::slice_from_raw_parts_mut(rust_gc_card_table().add(start), count)
        }
    }

    /// The indices of the cells that overlap a card. The first card includes the block header and the last may
    /// include some unused bytes. A large cell is the only cell of its entire run.
    fn cells_on_card(&self, card: usize) -> (usize, usize) {
        if self.config.large {
            return (0, 1);
        }
        let first = self.first_cell_index;
        let offset = self.config.cells_offset as usize;
        let index = |byte: usize| {
            let relative = byte.saturating_sub(offset);
            first + ((relative as u64 * u64::from(self.cell_index_magic)) >> 32) as usize
        };
        let start = index(card * CARD_SIZE);
        let end = (index((card + 1) * CARD_SIZE - 1) + 1).min(first + self.cell_count);
        (start, end)
    }

    /// The card that a cell starts on, which the total of external memory that it is part of belongs to.
    fn card_of_cell(&self, index: usize) -> usize {
        self.cell_address(0, index) / CARD_SIZE
    }

    /// Saves the old cells that might reach young cells. Nothing is marked yet, so the marks still identify exactly
    /// the old generation. Returns the bytes already counted by an earlier collection.
    pub(crate) fn remember_cells<const VERIFY: bool>(
        &self,
        mut enqueue: impl FnMut(RememberedCells),
    ) -> RememberedBytes {
        let mut bytes = RememberedBytes::default();
        if self.config.values_offset != 0 {
            return bytes;
        }
        for &block in &self.lists.borrow().blocks {
            // SAFETY: The heap is stopped, and the block belongs to this allocator.
            let descriptor = unsafe { &*self.descriptor(block) };
            let mut visit = |begin: usize, end: usize| {
                for word in begin / 64..end.div_ceil(64) {
                    let old = descriptor.mark_word(word).load(Ordering::Relaxed) & bitmap::word_mask(word, begin, end);
                    if old != 0 {
                        let first = old.trailing_zeros() as usize;
                        enqueue(RememberedCells {
                            first: self.cell_address(block, word * 64 + first),
                            stride: self.config.cell_size as usize,
                            mask: old >> first,
                        });
                        bytes.cells += old.count_ones() as usize
                            * descriptor.accounted_cell_size(self.config.cells_offset as usize);
                    }
                }
            };
            if VERIFY || !self.config.has_write_barriers {
                let (begin, end) = self.cells();
                visit(begin, end);
                continue;
            }

            if self.config.cache_external_memory_size {
                // NB: Each card keeps the total of the cells that start on it from the previous collection. New
                //     cells add to it as they are marked. If a cell changed its external memory we do not know
                //     the old amount, so recompute the totals of the cards that the cells on a dirty card start on.
                let totals = descriptor.external_bytes();
                let mut visited_until = 0;
                for_each_dirty_card(self.cards(block), |card| {
                    let (begin, end) = self.cells_on_card(card);
                    if begin >= end {
                        return;
                    }
                    // Only the first cell can start on an earlier card, which others may start on as well.
                    let first_card = self.card_of_cell(begin);
                    totals[first_card].store(0, Ordering::Relaxed);
                    if first_card != card && !self.config.large {
                        totals[card].store(0, Ordering::Relaxed);
                    }
                    let mut begin = begin;
                    while begin > self.first_cell_index && self.card_of_cell(begin - 1) == first_card {
                        begin -= 1;
                    }
                    let begin = begin.max(visited_until);
                    if begin < end {
                        visit(begin, end);
                        visited_until = end;
                    }
                });
                for total in totals {
                    bytes.external = bytes.external.saturating_add(total.load(Ordering::Relaxed));
                }
                continue;
            }

            // NB: Visiting a cell twice could put two markers in its trace at once. Cards are in address order,
            //     so a cell spanning cards need only be considered on the first dirty one.
            let mut visited_until = 0;
            for_each_dirty_card(self.cards(block), |card| {
                let (begin, end) = self.cells_on_card(card);
                let begin = begin.max(visited_until);
                if begin < end {
                    visit(begin, end);
                    visited_until = end;
                }
            });
        }
        bytes
    }

    /// Visits the parts of old value arrays that overlap dirty cards. This keeps a single store from making a
    /// minor collection read a whole array. Only the object that owns the array visits the values of a young one.
    pub(crate) fn remember_values(&self, mut visit: impl FnMut(&[u64])) {
        if self.config.values_offset == 0 {
            return;
        }
        for &block in &self.lists.borrow().blocks {
            // SAFETY: The heap is stopped, and the block belongs to this allocator.
            let descriptor = unsafe { &*self.descriptor(block) };
            for_each_dirty_card(self.cards(block), |card| {
                let (begin, end) = self.cells_on_card(card);
                let card_start = block + card * CARD_SIZE;
                for index in begin..end {
                    let cell = self.cell_address(block, index);
                    if !descriptor.is_marked(cell) {
                        continue;
                    }
                    let from = card_start.max(cell + self.config.values_offset as usize);
                    // The last card may extend past the initialized values, even after an in-place shrink.
                    let cell_end = if descriptor.cell_size == u32::MAX {
                        block + descriptor.run_blocks_or_head_distance as usize * BLOCK_SIZE
                    } else {
                        cell + descriptor.cell_size as usize
                    };
                    let to = cell_end.min(card_start + CARD_SIZE);
                    if from >= to {
                        continue;
                    }
                    // SAFETY: The allocator guarantees an initialized, aligned array of values up to the cell's end.
                    let start = core::ptr::with_exposed_provenance::<u64>(from);
                    visit(unsafe { ak::slice_from_raw_parts(start, (to - from) / size_of::<u64>()) });
                }
            });
        }
    }

    /// Makes the blocks that may hold dead cells pending sweep. Roots, including the registers and stack, were
    /// gathered with every unused slot of a local run given back, so all allocated cells are real cells.
    fn start_sweep(&self, minor: bool) -> usize {
        self.give_back_local_free_cells();
        let mut lists = self.lists.borrow_mut();
        let Lists {
            blocks,
            young,
            pending_sweep,
            usable,
            ..
        } = &mut *lists;
        debug_assert!(pending_sweep.is_empty());
        if minor {
            core::mem::swap(pending_sweep, young);
        } else {
            pending_sweep.extend_from_slice(blocks);
            young.clear();
        }
        // NB: Blocks are swept from the end of the list, so this sweeps them in the order of the list.
        pending_sweep.reverse();
        for (index, &block) in pending_sweep.iter().enumerate() {
            // SAFETY: Only this thread accesses the flags of the allocator's blocks.
            unsafe {
                let descriptor = self.descriptor(block);
                if self.config.large {
                    (*descriptor).large_list_index = index as u32;
                }
                (*descriptor).pending_sweep = true;
                (*descriptor).has_young_cells = false;
                (*descriptor).usable = false;
            }
        }
        if minor {
            // NB: An old block with free cells stays available to the allocator throughout a minor sweep.
            // SAFETY: As above.
            usable.retain(|&block| unsafe { (*self.descriptor(block)).usable });
        } else {
            usable.clear();
        }
        pending_sweep.len()
    }

    fn sweep_next_block(&self, defer_decommit: bool, stats: &mut SweepStats) -> bool {
        let Some(block) = self.lists.borrow_mut().pending_sweep.pop() else {
            return false;
        };
        self.sweep_block(block, defer_decommit, stats);
        true
    }

    /// Sweeps `block` now if the incremental sweep has yet to, which a test does instead of the sweep timer.
    fn sweep_pending_block(&self, block: usize, stats: &mut SweepStats) {
        {
            let mut lists = self.lists.borrow_mut();
            if self.config.large {
                // SAFETY: Only this thread sweeps the block.
                if !unsafe { (*self.descriptor(block)).pending_sweep } {
                    return;
                }
                self.remove_large_block(&mut lists.pending_sweep, block);
            } else {
                let Some(index) = lists.pending_sweep.iter().position(|&pending| pending == block) else {
                    return;
                };
                lists.pending_sweep.remove(index);
            }
        }
        self.sweep_block(block, true, stats);
    }

    /// Frees the cells of `block` that are allocated and not marked, after taking it off the list of pending blocks.
    fn sweep_block(&self, block: usize, defer_decommit: bool, stats: &mut SweepStats) {
        let descriptor = self.descriptor(block);
        // SAFETY: As in make_usable().
        unsafe { (*descriptor).pending_sweep = false };
        // SAFETY: Only the thread that owns the block changes which of its cells are pinned.
        let kept = unsafe { (*descriptor).kept_by_pins }.then(|| self.lists.borrow().kept_by_pins[&block]);
        let mut kept_cell_died = false;
        // SAFETY: As above.
        let cell_size = unsafe { (*descriptor).accounted_cell_size(self.config.cells_offset as usize) };
        let collected_before = stats.collected_cells;
        // The bitmaps have room for a block of the smallest cells. Only the
        // words up to the last cell of this allocator can hold allocated bits.
        let words = self.cells().1.div_ceil(64);
        // A block being swept keeps its descriptor. Borrow it only for the read, since a
        // destructor can call back into the allocator before we read the next word.
        let dead_cells = move |word: usize| {
            // SAFETY: As above. Only this thread changes the allocated bits, and the marks are atomic.
            let descriptor = unsafe { &*descriptor };
            descriptor.allocated[word] & !descriptor.mark_word(word).load(Ordering::Relaxed)
        };
        if self.frees_without_touching_cells() {
            // OPTIMIZATION: Cells without a destructor need nothing done but their allocated bits cleared, so the sweep
            //               never reads the cells that died, whose cache misses were most of its time.
            for word in 0..words {
                let dead = dead_cells(word);
                if dead == 0 {
                    continue;
                }
                kept_cell_died |= kept.as_ref().is_some_and(|kept| kept[word] & dead != 0);
                // SAFETY: Only this thread writes the allocated bits of its block.
                unsafe { (*descriptor).allocated[word] &= !dead };
                stats.collected_cells += dead.count_ones() as usize;
            }
        } else {
            // SAFETY: The count belongs to the heap of the allocator, which only this thread uses.
            unsafe { *self.config.block_sweeps_in_progress += 1 };
            for word in 0..words {
                loop {
                    // NB: Read again after each destructor, which may have allocated or freed cells elsewhere.
                    let dead = dead_cells(word);
                    if dead == 0 {
                        break;
                    }
                    let index = word * 64 + dead.trailing_zeros() as usize;
                    kept_cell_died |= kept.as_ref().is_some_and(|kept| bitmap::get(kept, index));
                    let cell = self.cell_address(block, index);
                    // SAFETY: The cell is allocated.
                    let moved_since_hashed = unsafe { has_moved_since_hashed(cell) };
                    // NB: The cell stays allocated while its destructor runs, so nothing that it allocates takes its slot.
                    // SAFETY: The cell is allocated and nothing marked it, so nothing reaches it any more.
                    unsafe { free_cell(cell, self.config.cell_size as usize, self.destroy_cell) };
                    if moved_since_hashed {
                        // SAFETY: The cell is one of the heap's, and moved since it was hashed.
                        unsafe { forget_identity_hash(self.config.heap, cell) };
                    }
                    // SAFETY: As above. The destructor has returned and the cell is still allocated.
                    unsafe { bitmap::clear(&mut (*descriptor).allocated, index) };
                    stats.collected_cells += 1;
                }
            }
            // SAFETY: As above.
            unsafe { *self.config.block_sweeps_in_progress -= 1 };
        }
        stats.collected_bytes += (stats.collected_cells - collected_before) * cell_size;
        if kept_cell_died {
            self.forget_cells_kept_by_pins(block);
        }
        stats.swept_blocks += 1;
        // SAFETY: As above. The surviving cells keep their marks for the next minor collection.
        let live = unsafe { bitmap::count(&(*descriptor).allocated) };
        if live == 0 {
            stats.freed_blocks += self.release_block(block, defer_decommit);
            return;
        }
        stats.live_cells += live;
        stats.live_bytes += live * cell_size;
        if live < self.cell_count && self.lists.borrow().local_block != block {
            self.make_usable(block);
        }
    }

    /// Whether sweeping can free dead cells by clearing their allocated bits alone: they have no destructor to run, no
    /// cell of the heap has a side table entry to drop, and no sanitizer wants freed cells poisoned.
    fn frees_without_touching_cells(&self) -> bool {
        // SAFETY: An allocator whose cells have no destructor belongs to a live LibGC heap, used on this thread.
        !cfg!(feature = "address-sanitizer")
            && self.destroy_cell.is_none()
            && !unsafe { has_cells_moved_since_hashed(self.config.heap) }
    }

    fn forget_cells_kept_by_pins(&self, block: usize) {
        self.lists.borrow_mut().kept_by_pins.remove(&block);
        // SAFETY: As in make_usable().
        unsafe { (*self.descriptor(block)).kept_by_pins = false };
    }

    /// Remembers that a collection could not empty `block` because of pins, so that compaction leaves it alone until
    /// one of the cells left in it dies. The cells left are the marked ones that did not move: the others died, and the
    /// sweep that follows frees them.
    fn keep_cells_pinned(&self, block: usize) {
        let mut kept = *self.allocated(block);
        for (word, kept_word) in kept.iter_mut().enumerate() {
            *kept_word &= self.mark_word(block, word).load(Ordering::Relaxed);
        }
        self.lists.borrow_mut().kept_by_pins.insert(block, kept);
        // SAFETY: As in make_usable().
        unsafe { (*self.descriptor(block)).kept_by_pins = true };
    }

    fn is_evacuated(&self, block: usize) -> bool {
        // SAFETY: Only the thread that owns the heap writes the evacuation state of its blocks, and not while it
        //         allocates.
        !unsafe { AtomicPtr::from_ptr(&raw mut (*self.descriptor(block)).evacuation) }
            .load(Ordering::Relaxed)
            .is_null()
    }

    /// Takes a free slot for a cell that moves, in a block that the collection does not evacuate. The evacuated blocks
    /// it comes across stop being usable, until the sweep that follows the collection lists them again.
    fn allocate_destination(&self) -> usize {
        loop {
            let last = self.lists.borrow().usable.last().copied();
            match last {
                Some(block) if self.is_evacuated(block) => {
                    self.lists.borrow_mut().usable.pop();
                    // SAFETY: As in make_usable().
                    unsafe { (*self.descriptor(block)).usable = false };
                }
                Some(block) => {
                    // NB: The next minor collection must recount external memory in both blocks of a move.
                    if self.config.cache_external_memory_size {
                        self.cards(block).fill(1);
                    }
                    return self.take_one(block);
                }
                None => {
                    let block = self.create_block();
                    self.make_usable(block);
                }
            }
        }
    }

    /// Frees the old slots without destroying their cells, since their copies live on.
    fn release_moved_cells(&self, block: usize) {
        // SAFETY: This thread owns the evacuated block. Copy the moving bits before clearing
        //         any marks or allocated bits.
        let descriptor = unsafe { &*self.descriptor(block) };
        let evacuation = descriptor.evacuation().expect("the block is evacuated");
        let (moving, _) = evacuation.moving_cells(descriptor);
        for (word, moved) in moving.into_iter().enumerate() {
            if moved == 0 {
                continue;
            }
            assert_eq!(
                self.allocated(block)[word] & moved,
                moved,
                "a cell that moved was allocated"
            );
            let mut bits = moved;
            while bits != 0 {
                let cell = self.cell_address(block, word * 64 + bits.trailing_zeros() as usize);
                bits &= bits - 1;
                // SAFETY: The cell moved, so nothing uses its old slot.
                unsafe { free_cell(cell, self.config.cell_size as usize, None) };
            }
            // NB: The destinations keep their marks. The old slots can hold young cells after the sweep.
            self.allocated(block)[word] &= !moved;
            self.mark_word(block, word).fetch_and(!moved, Ordering::Relaxed);
        }
        if self.config.cache_external_memory_size {
            self.cards(block).fill(1);
        }
    }
}

impl Drop for Allocator {
    fn drop(&mut self) {
        let blocks = core::mem::take(&mut self.lists.get_mut().blocks);
        for block in blocks {
            let descriptor = self.descriptor(block);
            // SAFETY: The heap is going away, so nothing accesses its blocks any more but markers of other heaps, which
            //         only read the heap of a block.
            unsafe {
                (*descriptor).usable = false;
                (*descriptor).pending_sweep = false;
                AtomicPtr::from_ptr(&raw mut (*descriptor).heap).store(core::ptr::null_mut(), Ordering::Release);
                let blocks = self.release_tails(block, 0);
                // NB: Another heap may not come along to use the blocks of this type for a long time.
                block_pool::shrink_run_of(self.config.pool, block, blocks, 0, false);
            }
        }
        // SAFETY: The pool outlives every allocator that takes blocks from it.
        unsafe { &*self.config.pool }.return_freed_blocks_to_system();
    }
}

/// # Safety
///
/// `config` must describe a live heap, pool and local free cells, which outlive the allocator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_create(config: *const AllocatorConfig) -> *mut Allocator {
    // SAFETY: The caller passes a valid config.
    abort_on_panic(|| Box::into_raw(Box::new(Allocator::new(unsafe { config.read() }))))
}

/// Lets go of every block of the allocator, whose heap is going away.
///
/// # Safety
///
/// `allocator` must come from rust_gc_allocator_create(), and nothing may use it after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_destroy(allocator: *mut Allocator) {
    // SAFETY: The caller passes an allocator from rust_gc_allocator_create().
    abort_on_panic(|| drop(unsafe { Box::from_raw(allocator) }));
}

/// # Safety
///
/// `allocator` must be a live allocator from rust_gc_allocator_create(), used on the thread that owns its heap.
unsafe fn allocator_from<'a>(allocator: *const Allocator) -> &'a Allocator {
    // SAFETY: The caller passes a live allocator.
    unsafe { &*allocator }
}

/// Hands out a cell once the local free cells ran out, see Allocator::allocate(). What the blocks it swept for that
/// did is added to `stats`.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_allocate(
    allocator: *const Allocator,
    can_sweep: bool,
    single_cell: bool,
    stats: &mut SweepStats,
) -> *mut c_void {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.allocate(can_sweep, single_cell, stats) as *mut c_void)
}

/// Hands out a large cell of `size` bytes, see Allocator::allocate_large().
///
/// # Safety
///
/// As for allocator_from(), and the allocator must be one for large cells.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_allocate_large(allocator: *const Allocator, size: usize) -> *mut c_void {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.allocate_large(size) as *mut c_void)
}

/// Resizes a large storage cell in place, or releases it for a size of zero.
///
/// # Safety
///
/// As for allocator_from(). The cell must belong to this allocator and need no destruction or finalization.
/// The caller will initialize any new tail and must never access the released part again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_try_resize_large_storage(
    allocator: *const Allocator,
    cell: *mut c_void,
    size: usize,
) -> bool {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.try_resize_large_storage(cell.addr(), size))
}

/// How many bytes the blocks of the allocator take.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_block_bytes(allocator: *const Allocator) -> usize {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.block_bytes.get())
}

/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_give_back_local_free_cells(allocator: *const Allocator) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.give_back_local_free_cells());
}

/// Sets up the old generation for marking, after the last sweep finished.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_prepare_for_marking(allocator: *const Allocator, minor: bool) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.prepare_for_marking(minor));
}

/// Makes the blocks of the generation being collected pending sweep, and returns how many there are.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_start_sweep(allocator: *const Allocator, minor: bool) -> usize {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.start_sweep(minor))
}

/// Sweeps the next block that is pending sweep, if there is one, and returns whether there was.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_sweep_next_block(
    allocator: *const Allocator,
    defer_decommit: bool,
    stats: &mut SweepStats,
) -> bool {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.sweep_next_block(defer_decommit, stats))
}

/// Sweeps `block` now if the incremental sweep has yet to.
///
/// # Safety
///
/// As for allocator_from(), and `block` must be one of the allocator's blocks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_sweep_pending_block(
    allocator: *const Allocator,
    block: *mut c_void,
    stats: &mut SweepStats,
) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.sweep_pending_block(block as usize, stats));
}

/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_block_count(allocator: *const Allocator) -> usize {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.lists.borrow().blocks.len())
}

/// The block at `index` of the allocator's list of blocks, which only changes as blocks come and go.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_block_at(allocator: *const Allocator, index: usize) -> *mut c_void {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.lists.borrow().blocks[index] as *mut c_void)
}

/// The block that the local free cells come from, or null.
///
/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_local_block(allocator: *const Allocator) -> *mut c_void {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.lists.borrow().local_block as *mut c_void)
}

/// # Safety
///
/// As for allocator_from().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_allocate_destination(allocator: *const Allocator) -> *mut c_void {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.allocate_destination() as *mut c_void)
}

/// # Safety
///
/// As for allocator_from(), and `block` must be a block of the allocator whose moving cells were just copied.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_release_moved_cells(allocator: *const Allocator, block: *mut c_void) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.release_moved_cells(block.addr()));
}

/// # Safety
///
/// As for allocator_from(), and `block` must be one of the allocator's blocks.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_gc_allocator_keep_cells_pinned(allocator: *const Allocator, block: *mut c_void) {
    // SAFETY: Forwarded from the caller.
    abort_on_panic(|| unsafe { allocator_from(allocator) }.keep_cells_pinned(block as usize));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::descriptor_for;
    use crate::block_pool::CHUNK_SIZE;
    use crate::evacuation::{Evacuation, PinReason};
    use core::cell::UnsafeCell;
    use std::sync::OnceLock;

    /// A heap region of its own for the tests, set up once for all of them.
    fn region_base() -> usize {
        static BASE: OnceLock<usize> = OnceLock::new();
        *BASE.get_or_init(|| {
            const SIZE: usize = 256 * 1024 * 1024;
            let reservation = crate::os::reserve_zeroed(2 * SIZE)
                .expect("reserve a test region")
                .as_ptr() as usize;
            let base = reservation.next_multiple_of(SIZE);
            crate::block::rust_gc_block_descriptor_table(SIZE);
            block_pool::rust_gc_heap_region_init(
                core::ptr::with_exposed_provenance_mut(base),
                CHUNK_SIZE,
                SIZE - 2 * CHUNK_SIZE,
            );
            base
        })
    }

    struct TestHeap {
        allocator: *mut Allocator,
        /// The allocator writes to these through the pointer in its config, so they are in an UnsafeCell.
        local: Box<UnsafeCell<LocalFreeCells>>,
        block_sweeps_in_progress: UnsafeCell<usize>,
        destroyed: RefCell<Vec<usize>>,
        /// How many cells the destructor of the next cells to die allocates.
        allocations_in_destructor: core::cell::Cell<usize>,
        pool: *const BlockPool,
    }

    unsafe extern "C" fn initialize_block(_: *mut c_void, _: *mut c_void) {}

    unsafe extern "C" fn destroy_cell(cell: *mut c_void) {
        // SAFETY: The cell is in a block of a test heap, which the descriptor of the block points to.
        let heap = unsafe { &*descriptor_for(region_base(), cell.addr()).heap().cast::<TestHeap>() };
        heap.destroyed.borrow_mut().push(cell.addr());
        for _ in 0..heap.allocations_in_destructor.replace(0) {
            heap.allocate();
        }
    }

    /// The part of a `CellTypeInfo` that allocators read.
    #[repr(C)]
    struct TestTypeInfo {
        before_destroy: [usize; TYPE_INFO_DESTROY_OFFSET / size_of::<usize>()],
        destroy: DestroyCell,
    }

    static TYPE_INFO: TestTypeInfo = TestTypeInfo {
        before_destroy: [0; _],
        destroy: destroy_cell,
    };

    impl TestHeap {
        fn new(cell_size: u32) -> Box<TestHeap> {
            Self::with_kind(cell_size, false, 0)
        }

        fn new_large(cell_size: u32) -> Box<TestHeap> {
            Self::with_kind(cell_size, true, 0)
        }

        fn with_kind(cell_size: u32, large: bool, values_offset: u32) -> Box<TestHeap> {
            let base = region_base();
            let mut heap = Box::new(TestHeap {
                allocator: core::ptr::null_mut(),
                local: Box::new(UnsafeCell::new(LocalFreeCells {
                    cursor: 0,
                    end: 0,
                    stride: cell_size as usize,
                })),
                block_sweeps_in_progress: UnsafeCell::new(0),
                destroyed: RefCell::new(Vec::new()),
                allocations_in_destructor: core::cell::Cell::new(0),
                pool: block_pool::rust_gc_block_pool_create(),
            });
            let config = AllocatorConfig {
                heap_region_base: base,
                heap: &raw mut *heap as *mut c_void,
                type_info: (&raw const TYPE_INFO).cast(),
                pool: heap.pool,
                local: heap.local.get(),
                cells_offset: 64,
                cell_size,
                traced_on_owner_thread_only: false,
                movable: !large,
                cache_external_memory_size: false,
                has_write_barriers: values_offset != 0,
                values_offset,
                large,
                context: &raw mut *heap as *mut c_void,
                initialize_block,
                block_sweeps_in_progress: heap.block_sweeps_in_progress.get(),
            };
            // SAFETY: The config describes this heap, which outlives the allocator.
            heap.allocator = unsafe { rust_gc_allocator_create(&config) };
            heap
        }

        fn local(&self) -> &LocalFreeCells {
            // SAFETY: Only this thread uses the local free cells, and the callers drop this reference before the
            //         allocator runs again.
            unsafe { &*self.local.get() }
        }

        fn allocator(&self) -> &Allocator {
            // SAFETY: The allocator lives as long as the heap.
            unsafe { &*self.allocator }
        }

        /// Allocates as the inline fast path does, falling back to the allocator.
        fn allocate(&self) -> usize {
            // SAFETY: Only this thread uses the local free cells, and the allocator does not run while this
            //         reference lives.
            let local_cell = unsafe { &mut *self.local.get() }.take();
            let cell = local_cell.unwrap_or_else(|| self.allocator().allocate(true, false, &mut SweepStats::default()));
            Self::construct(cell)
        }

        fn allocate_large(&self, size: usize) -> usize {
            Self::construct(self.allocator().allocate_large(size))
        }

        /// Writes the part of a cell's header that the allocator reads.
        fn construct(cell: usize) -> usize {
            // SAFETY: The cell was just handed out, and every cell has room for the header.
            unsafe { core::ptr::with_exposed_provenance_mut::<u8>(cell + CELL_STATE_OFFSET).write(CELL_STATE_LIVE) };
            cell
        }

        fn mark(&self, cell: usize) {
            let block = cell & !(BLOCK_SIZE - 1);
            let index = self.allocator().cell_index(cell);
            self.allocator()
                .mark_word(block, index / 64)
                .fetch_or(bitmap::bit(index), Ordering::Relaxed);
        }

        fn collect(&self, marked: &[usize]) -> SweepStats {
            self.collect_with(marked, true)
        }

        /// Collects with or without leaving freed blocks to the decommit worker, which takes them out of the pool for
        /// a while.
        fn collect_with(&self, marked: &[usize], defer_decommit: bool) -> SweepStats {
            self.allocator().give_back_local_free_cells();
            self.allocator().prepare_for_marking(false);
            for &cell in marked {
                self.mark(cell);
            }
            self.allocator().start_sweep(false);
            let mut stats = SweepStats::default();
            while self.allocator().sweep_next_block(defer_decommit, &mut stats) {}
            stats
        }

        fn allocated_count(&self) -> usize {
            let lists = self.allocator().lists.borrow();
            lists
                .blocks
                .iter()
                .map(|&block| bitmap::count(self.allocator().allocated(block)))
                .sum()
        }
    }

    impl Drop for TestHeap {
        fn drop(&mut self) {
            // SAFETY: Nothing uses the allocator or the pool after this.
            unsafe {
                rust_gc_allocator_destroy(self.allocator);
                block_pool::rust_gc_block_pool_destroy(self.pool);
            }
        }
    }

    #[test]
    fn the_smallest_cells_use_the_last_bit_of_the_block() {
        let heap = TestHeap::new(MIN_CELL_SIZE as u32);
        let count = heap.allocator().cell_count;
        let cells: Vec<_> = (0..count).map(|_| heap.allocate()).collect();
        let last = cells[count - 1];
        assert_eq!(last % BLOCK_SIZE, BLOCK_SIZE - MIN_CELL_SIZE);
        assert_eq!(heap.collect(&[last]).collected_cells, count - 1);
        assert_eq!(heap.allocated_count(), 1);
        assert_eq!(heap.collect(&[]).collected_cells, 1);
        assert_eq!(heap.destroyed.borrow().last(), Some(&last));
    }

    #[test]
    fn minor_sweeps_only_blocks_that_handed_out_young_cells() {
        let heap = TestHeap::new(64);
        let allocator = heap.allocator();
        let old: Vec<_> = (0..allocator.cell_count * 2).map(|_| heap.allocate()).collect();
        heap.collect(&old);
        let young = heap.allocate();
        allocator.give_back_local_free_cells();
        allocator.prepare_for_marking(true);
        assert_eq!(allocator.start_sweep(true), 1);
        let mut stats = SweepStats::default();
        assert!(allocator.sweep_next_block(true, &mut stats));
        assert!(!allocator.sweep_next_block(true, &mut stats));
        assert_eq!(stats.freed_blocks, 1);
        assert_eq!(heap.destroyed.borrow().as_slice(), &[young]);
        assert_eq!(heap.allocated_count(), old.len());
        assert_eq!(heap.collect(&[]).collected_cells, old.len());
    }

    #[test]
    fn dirty_cards_remember_each_overlapping_old_cell_once() {
        for size in [16, 24, 40, 128, 512, 800, 8192] {
            let heap = TestHeap::new(size);
            // SAFETY: The test is the only user of the allocator and has not allocated anything yet.
            unsafe { (*heap.allocator).config.has_write_barriers = true };
            let allocator = heap.allocator();
            let cells: Vec<_> = (0..allocator.cell_count).map(|_| heap.allocate()).collect();
            let old: Vec<_> = cells.iter().copied().step_by(2).collect();
            heap.collect(&old);
            let block = cells[0] & !(BLOCK_SIZE - 1);
            // Exercise every possible card boundary, including the block header and padding at the end.
            for card in 0..CARDS_PER_BLOCK {
                allocator.cards(block)[card] = 1;
                let start = block + card * CARD_SIZE;
                let expected: Vec<_> = old
                    .iter()
                    .copied()
                    .filter(|&cell| cell < start + CARD_SIZE && cell + size as usize > start)
                    .collect();
                let mut remembered = Vec::new();
                let bytes = allocator.remember_cells::<false>(|cells| cells.visit(|cell| remembered.push(cell)));
                assert_eq!(remembered, expected);
                assert_eq!(bytes.cells, expected.len() * size as usize);
                assert_eq!(allocator.remember_cells::<false>(|_| panic!("clean card")).cells, 0);
            }
            allocator.cards(block).fill(1);
            let mut remembered = Vec::new();
            allocator.remember_cells::<false>(|cells| cells.visit(|cell| remembered.push(cell)));
            assert_eq!(remembered, old);
        }
    }

    #[test]
    fn dirty_cards_recount_external_memory_of_the_cells_that_share_a_total() {
        for size in [16, 24, 40, 128, 512, 800, 8192] {
            let heap = TestHeap::new(size);
            // SAFETY: The test is the only user of the allocator and has not allocated anything yet.
            unsafe {
                (*heap.allocator).config.has_write_barriers = true;
                (*heap.allocator).config.cache_external_memory_size = true;
            }
            let allocator = heap.allocator();
            let cells: Vec<_> = (0..allocator.cell_count).map(|_| heap.allocate()).collect();
            heap.collect(&cells);
            let block = cells[0] & !(BLOCK_SIZE - 1);
            // SAFETY: The test is the only user of the allocator.
            let totals = unsafe { &*allocator.descriptor(block) }.external_bytes();
            // Stands in for the marker, which adds up the cells it visits.
            let count = |cell: usize| totals[(cell - block) / CARD_SIZE].fetch_add(1, Ordering::Relaxed);
            for &cell in &cells {
                count(cell);
            }
            for card in 0..CARDS_PER_BLOCK {
                // Two dirty cards in a row must not count the cells they share twice.
                let dirty = card..(card + 2).min(CARDS_PER_BLOCK);
                allocator.cards(block)[dirty.clone()].fill(1);
                let mut remembered = Vec::new();
                let bytes = allocator.remember_cells::<false>(|cells| cells.visit(|cell| remembered.push(cell)));
                assert_eq!(bytes.external + remembered.len(), cells.len());
                let (start, end) = (block + dirty.start * CARD_SIZE, block + dirty.end * CARD_SIZE);
                for &cell in &cells {
                    if cell < end && cell + size as usize > start {
                        assert!(remembered.contains(&cell));
                    }
                }
                // The cells on a card, and those that start on the card before it.
                assert!(remembered.len() <= 3 * CARD_SIZE / size as usize + 3);
                for &cell in &remembered {
                    count(cell);
                }
                let bytes = allocator.remember_cells::<false>(|_| panic!("clean card"));
                assert_eq!(bytes.external, cells.len());
            }
        }
    }

    #[test]
    fn dirty_cards_in_large_value_arrays_only_visit_changed_ranges() {
        let heap = TestHeap::with_kind(16, true, 16);
        let allocator = heap.allocator();
        let size = 4 * BLOCK_SIZE - allocator.config.cells_offset as usize;
        let cell = heap.allocate_large(size);
        // SAFETY: The entire cell has just been allocated.
        unsafe { core::ptr::write_bytes(cell as *mut u8, 0, size) };
        heap.collect(&[cell]);
        let block = cell & !(BLOCK_SIZE - 1);
        let last = 4 * CARDS_PER_BLOCK - 1;
        allocator.cards(block)[0] = 1;
        allocator.cards(block)[last] = 1;
        let mut ranges = Vec::new();
        allocator.remember_values(|values| ranges.push((values.as_ptr().addr(), size_of_val(values))));
        assert_eq!(
            ranges,
            [(cell + 16, CARD_SIZE - 80), (block + last * CARD_SIZE, CARD_SIZE)]
        );
        allocator.remember_values(|_| panic!("clean card"));

        // Shrinking within the last block leaves one dirty card partly inside the cell and one entirely outside.
        let shorter = size - CARD_SIZE - size_of::<u64>();
        assert!(allocator.try_resize_large_storage(cell, shorter));
        assert_eq!(allocator.block_bytes.get(), 4 * BLOCK_SIZE);
        // SAFETY: The test is the only user of the allocator.
        let descriptor = unsafe { &*allocator.descriptor(block) };
        assert_eq!(descriptor.cell_size as usize, shorter);
        assert_eq!(
            descriptor.accounted_cell_size(allocator.config.cells_offset as usize),
            size
        );
        allocator.cards(block)[last - 1..=last].fill(1);
        ranges.clear();
        allocator.remember_values(|values| ranges.push((values.as_ptr().addr(), size_of_val(values))));
        assert_eq!(ranges, [(block + (last - 1) * CARD_SIZE, CARD_SIZE - size_of::<u64>())]);
        assert_eq!(heap.collect(&[]).collected_bytes, size);
    }

    #[test]
    fn resizing_large_storage_keeps_marks_and_updates_interior_pointer_lookups() {
        let heap = TestHeap::new_large(24);
        let allocator = heap.allocator();
        let size = |blocks: usize| blocks * BLOCK_SIZE - allocator.config.cells_offset as usize;

        // Put six contiguous blocks in this pool, independent of allocations in other tests.
        heap.allocate_large(size(6));
        heap.collect_with(&[], false);
        // SAFETY: The test heap owns this pool for the lifetime of the allocator.
        let pool = unsafe { &*heap.pool };
        pool.return_freed_blocks_to_system();
        let cell = heap.allocate_large(size(1));
        let next = heap.allocate_large(size(2));
        // The returned blocks after `next` cannot be used to extend `cell` until `next` is free too.
        assert!(!allocator.try_resize_large_storage(cell, size(3)));
        assert_eq!(allocator.block_bytes.get(), 3 * BLOCK_SIZE);
        assert_eq!(heap.collect_with(&[cell], false).freed_blocks, 2);
        assert_eq!(next, cell + BLOCK_SIZE);
        pool.return_freed_blocks_to_system();
        assert!(allocator.try_resize_large_storage(cell, size(5)));
        let block = cell & !(BLOCK_SIZE - 1);
        // SAFETY: Only this thread uses these descriptors.
        unsafe {
            let tail = &*allocator.descriptor(block + 4 * BLOCK_SIZE);
            assert_eq!(tail.kind, BLOCK_KIND_LARGE_CELL_TAIL);
            assert_eq!(tail.run_blocks_or_head_distance, 4);
            assert!((*allocator.descriptor(block)).is_marked(cell));
        }
        assert_eq!(allocator.block_bytes.get(), 5 * BLOCK_SIZE);
        assert!(allocator.try_resize_large_storage(cell, size(2)));
        // SAFETY: Only this thread uses these descriptors.
        unsafe {
            let head = &*allocator.descriptor(block);
            assert_eq!(head.kind, BLOCK_KIND_LARGE_CELL_HEAD);
            assert_eq!(head.cell_size as usize, size(2));
            assert_eq!(head.run_blocks_or_head_distance, 2);
            assert!(head.is_marked(cell));
            assert_eq!((*allocator.descriptor(block + 4 * BLOCK_SIZE)).kind, BLOCK_KIND_CELLS);
        }
        assert_eq!(allocator.block_bytes.get(), 2 * BLOCK_SIZE);
        assert_eq!(heap.collect(&[]).collected_bytes, size(2));
        assert_eq!(allocator.block_bytes.get(), 0);
    }

    #[test]
    fn large_storage_can_be_replaced_before_during_and_after_a_sweep() {
        let heap = TestHeap::new_large(24);
        let allocator = heap.allocator();
        let size = 2 * BLOCK_SIZE - allocator.config.cells_offset as usize;
        let cells = [(); 6].map(|()| heap.allocate_large(size));
        allocator.free_large_storage(cells[1]);
        allocator.free_large_storage(cells[5]);
        assert_eq!(heap.allocated_count(), 4);
        allocator.prepare_for_marking(true);
        for index in [0, 2, 3, 4] {
            heap.mark(cells[index]);
        }
        assert_eq!(allocator.start_sweep(true), 4);
        allocator.free_large_storage(cells[2]);
        allocator.free_large_storage(cells[0]);
        let mut stats = SweepStats::default();
        while allocator.sweep_next_block(false, &mut stats) {}
        assert_eq!(stats.swept_blocks, 2);
        allocator.free_large_storage(cells[4]);
        assert_eq!(heap.allocated_count(), 1);
        assert_eq!(allocator.block_bytes.get(), 2 * BLOCK_SIZE);
        assert_eq!(heap.collect(&[]).freed_blocks, 2);
        assert_eq!(allocator.block_bytes.get(), 0);
    }

    #[test]
    fn a_large_cell_takes_blocks_of_its_own_that_find_its_start() {
        let heap = TestHeap::new_large(64);
        let size = 5 * BLOCK_SIZE + 100;
        let cell = heap.allocate_large(size);
        let block = cell & !(BLOCK_SIZE - 1);
        assert_eq!(cell - block, 64);
        assert_eq!(heap.allocator().block_bytes.get(), 6 * BLOCK_SIZE);
        // SAFETY: The blocks are the heap's, whose descriptors only this thread writes.
        unsafe {
            let head = &*heap.allocator().descriptor(block);
            assert_eq!(head.kind, BLOCK_KIND_LARGE_CELL_HEAD);
            assert_eq!(head.run_blocks_or_head_distance, 6);
            assert_eq!(head.cell_size as usize, size);
            assert_eq!(heap.allocator().cell_index(cell + 4000), 0);
            for distance in 1..6 {
                let tail = &*heap.allocator().descriptor(block + distance * BLOCK_SIZE);
                assert_eq!(tail.kind, BLOCK_KIND_LARGE_CELL_TAIL);
                assert_eq!(tail.run_blocks_or_head_distance as usize, distance);
                assert!(tail.heap().is_null());
            }
        }
    }

    #[test]
    fn dead_large_cells_give_their_blocks_back_for_longer_cells() {
        let heap = TestHeap::new_large(64);
        // A cell of this size takes `n` blocks.
        let blocks = |n: usize| n * BLOCK_SIZE - 64;
        // NB: Other tests take blocks from the region meanwhile, so the cells that must be next to each other come from
        //     one run that this heap's pool holds. Nothing goes to the decommit worker, which would hold runs back.
        let whole = heap.allocate_large(blocks(5));
        heap.collect_with(&[], false);
        let first = heap.allocate_large(blocks(2));
        let second = heap.allocate_large(blocks(3));
        let kept = heap.allocate_large(blocks(1));
        let stats = heap.collect_with(&[kept], false);
        assert_eq!(stats.collected_cells, 2);
        assert_eq!(stats.collected_bytes, blocks(2) + blocks(3));
        assert_eq!(heap.allocator().block_bytes.get(), BLOCK_SIZE);
        // SAFETY: The blocks are the heap's, whose descriptors only this thread writes.
        unsafe {
            let run = if first < second { first } else { second };
            let tail = &*heap.allocator().descriptor((run & !(BLOCK_SIZE - 1)) + BLOCK_SIZE);
            assert_eq!(tail.kind, BLOCK_KIND_CELLS);
        }
        // The two freed runs are next to each other, so they make up one run long enough for a longer cell.
        let longer = heap.allocate_large(blocks(5));
        assert_eq!(longer, whole);
    }

    #[test]
    fn hands_out_runs_of_distinct_cells() {
        let heap = TestHeap::new(48);
        let cell_count = heap.allocator().cell_count;
        let cells: Vec<usize> = (0..cell_count * 3 + 5).map(|_| heap.allocate()).collect();
        let mut sorted = cells.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), cells.len());
        assert_eq!(heap.allocator().lists.borrow().blocks.len(), 4);
        for &cell in &cells {
            let offset = (cell & (BLOCK_SIZE - 1)) - 64;
            assert_eq!(offset % 48, 0);
            assert!(offset / 48 < cell_count);
        }
    }

    #[test]
    fn sweeps_unmarked_cells_and_reuses_their_slots() {
        let heap = TestHeap::new(64);
        let cells: Vec<usize> = (0..100).map(|_| heap.allocate()).collect();
        let survivors: Vec<usize> = cells.iter().copied().step_by(2).collect();
        let stats = heap.collect(&survivors);
        assert_eq!(stats.collected_cells, 50);
        assert_eq!(stats.live_cells, 50);
        assert_eq!(heap.allocated_count(), 50);
        assert!(heap.destroyed.borrow().iter().all(|cell| !survivors.contains(cell)));

        // The holes come back one run of one cell at a time.
        let first = heap.allocate();
        assert_eq!(first, cells[1]);
        let second = heap.allocate();
        assert_eq!(second, cells[3]);
    }

    #[test]
    fn gives_back_what_is_left_of_the_local_run() {
        let heap = TestHeap::new(64);
        heap.allocate();
        heap.allocator().give_back_local_free_cells();
        assert_eq!(heap.allocated_count(), 1);
        assert_eq!(heap.local().cursor, heap.local().end);
    }

    #[test]
    fn lets_go_of_blocks_whose_cells_all_died() {
        let heap = TestHeap::new(128);
        let cell_count = heap.allocator().cell_count;
        let cells: Vec<usize> = (0..cell_count * 2).map(|_| heap.allocate()).collect();
        let stats = heap.collect(&cells[cell_count..]);
        assert_eq!(stats.freed_blocks, 1);
        assert_eq!(heap.allocator().lists.borrow().blocks.len(), 1);
        // SAFETY: The block was released, so its descriptor no longer names a heap.
        let descriptor = unsafe { &*heap.allocator().descriptor(cells[0] & !(BLOCK_SIZE - 1)) };
        assert!(descriptor.heap().is_null());
    }

    #[test]
    fn batches_of_scattered_cells_return_unused_slots_before_marking() {
        let heap = TestHeap::new(32);
        let allocator = heap.allocator();
        let cells: Vec<_> = (0..allocator.cell_count).map(|_| heap.allocate()).collect();
        let survivors: Vec<_> = cells.iter().step_by(2).copied().collect();
        heap.collect(&survivors);
        assert_eq!(heap.allocate(), cells[1]);
        assert_eq!(heap.local().stride, size_of::<usize>());
        assert!(heap.local().cursor < heap.local().end);
        assert_eq!(heap.allocate(), cells[3]);
        allocator.give_back_local_free_cells();
        assert_eq!(heap.allocated_count(), survivors.len() + 2);

        // A minor collection must distinguish the two new cells from the old survivors.
        allocator.prepare_for_marking(true);
        heap.mark(cells[3]);
        assert_eq!(allocator.start_sweep(true), 1);
        assert!(allocator.sweep_next_block(true, &mut SweepStats::default()));
        assert_eq!(heap.allocated_count(), survivors.len() + 1);
        // Exhaust several batches, including the last partial one, without taking another block.
        for &cell in cells.iter().skip(1).step_by(2).filter(|&&cell| cell != cells[3]) {
            assert_eq!(heap.allocate(), cell);
        }
        assert_eq!(heap.allocated_count(), cells.len());
        assert_eq!(allocator.lists.borrow().blocks.len(), 1);
    }

    #[test]
    fn a_destructor_may_allocate_while_its_block_is_swept() {
        let heap = TestHeap::new(64);
        let cell_count = heap.allocator().cell_count;
        // Two full blocks, where the cells of the first die and the second keeps one cell.
        let cells: Vec<usize> = (0..cell_count * 2).map(|_| heap.allocate()).collect();
        heap.allocations_in_destructor.set(cell_count + 3);
        heap.collect(&cells[cell_count..cell_count + 1]);
        // NB: The sweep of the second block happened for an allocation of the destructor.
        assert_eq!(heap.destroyed.borrow().len(), cell_count * 2 - 1);
        // The destructor allocated cell_count + 3 cells, which a new block and the slots the sweep freed already took.
        let allocated_by_destructor = heap.allocated_count() - 1;
        // NB: The cells of the local run that were not handed out yet count as allocated.
        let local_left = (heap.local().end - heap.local().cursor) / heap.local().stride;
        assert_eq!(allocated_by_destructor - local_left, cell_count + 3);
        // No slot that a destructor ran for was handed out before its destructor returned.
        let mut distinct = heap.destroyed.borrow().clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), heap.destroyed.borrow().len());
    }

    #[test]
    fn a_run_that_a_destructor_takes_during_an_allocation_is_handed_out() {
        let heap = TestHeap::new(64);
        let cell_count = heap.allocator().cell_count;
        let cells: Vec<usize> = (0..cell_count).map(|_| heap.allocate()).collect();
        heap.allocator().give_back_local_free_cells();
        heap.mark(cells[0]);
        heap.allocator().start_sweep(false);
        // The next allocation sweeps the block, whose first dead cell's destructor allocates one cell.
        heap.allocations_in_destructor.set(1);
        let cell = heap.allocate();
        // NB: Every allocated cell is the destructor's, this one, or the survivor, or is still in the local run.
        let local_left = (heap.local().end - heap.local().cursor) / heap.local().stride;
        assert_eq!(heap.allocated_count(), 3 + local_left);
        assert_ne!(cell, cells[0]);
    }

    #[test]
    fn evacuation_moves_cells_out_of_blocks_that_the_sweep_then_lets_go_of() {
        let heap = TestHeap::new(64);
        let cell_count = heap.allocator().cell_count;
        let cells: Vec<usize> = (0..cell_count * 2).map(|_| heap.allocate()).collect();
        // Half of each block survives a first collection, which leaves room for the cells that move.
        let survivors: Vec<usize> = cells.iter().copied().step_by(2).collect();
        heap.collect(&survivors);
        heap.destroyed.borrow_mut().clear();

        // The next collection marks half of the survivors, and evacuates the first block before it sweeps.
        heap.allocator().give_back_local_free_cells();
        heap.allocator().prepare_for_marking(false);
        let marked: Vec<usize> = survivors.iter().copied().step_by(2).collect();
        for &cell in &marked {
            heap.mark(cell);
        }
        let evacuated = cells[0] & !(BLOCK_SIZE - 1);
        // SAFETY: All zeros is an evacuation with nothing pinned or moved yet.
        let mut evacuation: Evacuation = unsafe { core::mem::zeroed() };
        // SAFETY: Nothing else uses the descriptor while this test runs.
        unsafe { (*heap.allocator().descriptor(evacuated)).evacuation = &raw mut evacuation };
        let mut destinations = Vec::new();
        for _ in marked.iter().filter(|&&cell| cell & !(BLOCK_SIZE - 1) == evacuated) {
            let destination = heap.allocator().allocate_destination();
            assert_ne!(destination & !(BLOCK_SIZE - 1), evacuated);
            // NB: The dead cells are not swept yet, so their slots are not free to take.
            assert!(!survivors.contains(&destination));
            heap.mark(destination);
            destinations.push(destination);
        }
        heap.allocator().release_moved_cells(evacuated);
        // SAFETY: As above.
        unsafe { (*heap.allocator().descriptor(evacuated)).evacuation = core::ptr::null_mut() };

        // The sweep destroys the cells that died, in the evacuated block too, and lets go of the block.
        heap.allocator().start_sweep(false);
        let mut stats = SweepStats::default();
        while heap.allocator().sweep_next_block(true, &mut stats) {}
        assert_eq!(stats.freed_blocks, 1);
        assert_eq!(heap.allocator().lists.borrow().blocks.len(), 1);
        let destroyed = heap.destroyed.borrow();
        assert_eq!(destroyed.len(), survivors.len() - marked.len());
        assert!(
            destroyed
                .iter()
                .all(|cell| !marked.contains(cell) && !destinations.contains(cell))
        );
        assert_eq!(heap.allocated_count(), marked.len());
    }

    #[test]
    fn releasing_a_block_of_moves_leaves_pinned_and_dead_cells_for_sweep() {
        let heap = TestHeap::new(40);
        let allocator = heap.allocator();
        let cells: Vec<_> = (0..allocator.cell_count).map(|_| heap.allocate()).collect();
        allocator.give_back_local_free_cells();
        let block = cells[0] & !(BLOCK_SIZE - 1);
        // SAFETY: All zeros is an evacuation with nothing pinned or moved yet.
        let mut evacuation: Evacuation = unsafe { core::mem::zeroed() };
        // SAFETY: The block belongs to this heap and the evacuation stays live until we detach it.
        unsafe { (*allocator.descriptor(block)).evacuation = &raw mut evacuation };
        // SAFETY: This thread owns the block. The descriptor is only borrowed until the release.
        let descriptor = unsafe { &*allocator.descriptor(block) };

        // The first cell has bit 1. Move cells on either side of a word boundary and in the last word.
        let moving = [cells[0], cells[62], cells[63], *cells.last().unwrap()];
        for cell in moving {
            heap.mark(cell);
        }
        heap.mark(cells[1]);
        heap.mark(cells[64]);
        evacuation.pin(descriptor, cells[1], PinReason::Root);
        evacuation.pin(descriptor, cells[1], PinReason::Edge);
        evacuation.pin(descriptor, cells[64], PinReason::Edge);
        let (_, pinned) = evacuation.moving_cells(descriptor);
        assert_eq!((pinned.by_root, pinned.by_edge), (1, 1));

        allocator.release_moved_cells(block);
        // SAFETY: Nothing else accesses the evacuation.
        unsafe { (*allocator.descriptor(block)).evacuation = core::ptr::null_mut() };
        assert!(heap.destroyed.borrow().is_empty());
        assert_eq!(heap.allocated_count(), cells.len() - moving.len());
        allocator.start_sweep(false);
        assert!(allocator.sweep_next_block(true, &mut SweepStats::default()));
        assert_eq!(heap.allocated_count(), 2);
        for cell in [cells[1], cells[64]] {
            assert!(bitmap::get(allocator.allocated(block), allocator.cell_index(cell)));
        }
    }

    #[test]
    fn blocks_kept_by_pins_are_forgotten_once_a_kept_cell_dies() {
        let heap = TestHeap::new(64);
        let cells: Vec<usize> = (0..10).map(|_| heap.allocate()).collect();
        let block = cells[0] & !(BLOCK_SIZE - 1);
        // NB: A collection keeps the cells that pins left in a block it evacuated once they moved, before it sweeps.
        for &cell in &cells {
            heap.mark(cell);
        }
        heap.allocator().keep_cells_pinned(block);
        heap.collect(&cells);
        // SAFETY: Nothing else uses the descriptor while this test runs.
        let kept_by_pins = || unsafe { (*heap.allocator().descriptor(block)).kept_by_pins };
        assert!(kept_by_pins());

        // A cell that came after the block was kept dies, which leaves it kept.
        let newcomer = heap.allocate();
        heap.collect(&cells);
        assert!(heap.destroyed.borrow().contains(&newcomer));
        assert!(kept_by_pins());

        // One of the cells it kept dies.
        heap.collect(&cells[1..]);
        assert!(!kept_by_pins());
    }
}
