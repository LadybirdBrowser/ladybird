/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cells of a Rust type in a LibGC heap: allocated, traced through a member or a word, held weakly and destroyed.
//! TestGCRustAPI runs this from a C++ test, as Rust code that allocates from a heap has to run in a process that the
//! C++ build links. The cargo test binary of the crate links no LibGC, so the crate is empty there.

#![cfg(not(test))]

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use libgc_api::capi::{self, CellTypeInfo, GCVisitor};
use libgc_api::cell::{self, Allocator, RustCell};
use libgc_api::layout::{CELL_IDENTITY_HASH_STATE_OFFSET, CELL_KIND_OFFSET, CELL_STATE_OFFSET, check_layout};
use libgc_api::member::{compress, decompress, store_member};
use libgc_api::{MemberSlot, Trace, Visitor, WeakImpl, walk};

/// A field that holds a test cell or null.
#[repr(transparent)]
struct TestMember(Cell<u32>);

// SAFETY: The field is a u32 that holds 0 or the compressed pointer of a live test cell.
unsafe impl MemberSlot for TestMember {
    fn slot(&self) -> *const u32 {
        self.0.as_ptr()
    }

    fn cell_address(&self) -> Option<NonNull<c_void>> {
        let compressed = self.0.get();
        if compressed == 0 {
            return None;
        }
        NonNull::new(core::ptr::with_exposed_provenance_mut(decompress(
            capi::gc_heap_region_base(),
            compressed,
        )))
    }
}

// SAFETY: Visits the cell the field names.
unsafe impl Trace for TestMember {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        visitor.visit_member(self);
    }
}

impl TestMember {
    fn set(&self, cell: NonNull<TestCell>) {
        let compressed = compress(capi::gc_heap_region_base(), cell.as_ptr().expose_provenance());
        store_member(&self.0, compressed);
    }
}

/// The header of a test cell, as LibGC reads it, after the word that holds the vtable pointer of a C++ cell.
#[repr(C)]
struct CellHeader {
    implementation_word: [u8; 8],
    identity_hash_state: u8,
    state: u8,
    kind: u8,
}

const _: () = assert!(
    core::mem::offset_of!(CellHeader, identity_hash_state) == CELL_IDENTITY_HASH_STATE_OFFSET
        && core::mem::offset_of!(CellHeader, state) == CELL_STATE_OFFSET
        && core::mem::offset_of!(CellHeader, kind) == CELL_KIND_OFFSET
);

impl CellHeader {
    const fn new() -> Self {
        Self {
            implementation_word: [0; 8],
            identity_hash_state: 0,
            state: cell::CELL_STATE_LIVE,
            kind: cell::CELL_KIND_OTHER,
        }
    }
}

// SAFETY: The header holds no cells.
unsafe impl Trace for CellHeader {
    fn trace(&self, _: &mut Visitor) {}
}

#[derive(Trace)]
#[repr(C)]
struct TestCell {
    header: CellHeader,
    next: TestMember,
    #[gc(untraced = "a count the test owns, which outlives every cell")]
    destroyed: *const Cell<u32>,
}

impl Drop for TestCell {
    fn drop(&mut self) {
        // SAFETY: The count outlives every cell.
        let destroyed = unsafe { &*self.destroyed };
        destroyed.set(destroyed.get() + 1);
    }
}

// SAFETY: The type is #[repr(C)], starts with its header and is 24 bytes.
unsafe impl RustCell for TestCell {
    const NAME: &'static str = "TestCell";
}

static TYPE_INFO: CellTypeInfo = cell::type_info_of::<TestCell>(None);

/// A cell that refers to a test cell by a word, which it has the collector take the way it takes a word of the stack.
#[repr(C)]
struct WordCell {
    header: CellHeader,
    word: Cell<usize>,
}

// SAFETY: Visits the cell the word refers to. Only the thread that owns the heap may visit a word this way, which is
//         where the allocator of these cells has them traced.
unsafe impl Trace for WordCell {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        let Some(raw) = visitor.as_raw() else {
            return;
        };
        // SAFETY: The cell is live, and the word is its own.
        unsafe {
            let heap = cell::heap_of(NonNull::from_ref(self));
            capi::gc_visitor_visit_conservatively(raw.as_ptr(), &*heap, self.word.as_ptr(), 1);
        }
    }
}

// SAFETY: The type is #[repr(C)], starts with its header and is 24 bytes.
unsafe impl RustCell for WordCell {
    const NAME: &'static str = "WordCell";
}

static WORD_TYPE_INFO: CellTypeInfo = cell::type_info_of::<WordCell>(None);

/// The type info of the test cells of an allocator whose cells may move, which has blocks of its own.
static MOVABLE_TYPE_INFO: CellTypeInfo = cell::type_info_of::<TestCell>(None);

/// How often the external memory of a cell was measured.
static MEASUREMENTS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn measure_external_memory(_: *const c_void) -> usize {
    MEASUREMENTS.fetch_add(1, Ordering::Relaxed);
    10
}

/// The type info of test cells that may move and that claim to hold memory outside the heap.
static MEASURED_TYPE_INFO: CellTypeInfo = CellTypeInfo {
    external_memory_size: Some(measure_external_memory),
    ..cell::type_info_of::<TestCell>(None)
};

unsafe extern "C" fn gather_no_roots(_context: *mut c_void, _visitor: *mut GCVisitor) {}

#[unsafe(no_mangle)]
pub extern "C" fn libgc_api_test_cells_live_while_reachable_and_are_destroyed_once_not() {
    check_layout();
    let destroyed = Box::new(Cell::new(0));
    // SAFETY: The heap is used from this thread only, and destroyed before the allocator.
    unsafe {
        let heap = capi::gc_heap_create(gather_no_roots, core::ptr::null_mut(), false);
        capi::gc_heap_set_incremental_sweep_enabled(&*heap, false);
        let allocator = Allocator::new(&TYPE_INFO, TestCell::NAME, core::ptr::from_ref(&TYPE_INFO).cast());
        let new_cell = || {
            cell::allocate_with(heap, &allocator, |_| TestCell {
                header: CellHeader::new(),
                next: TestMember(Cell::new(0)),
                destroyed: &raw const *destroyed,
            })
        };

        let root = new_cell();
        // NB: A cell that names itself, as cells whose fields hold their own address are made.
        let reached = cell::allocate_with(heap, &allocator, |cell: NonNull<TestCell>| {
            let next = TestMember(Cell::new(0));
            next.set(cell);
            TestCell {
                header: CellHeader::new(),
                next,
                destroyed: &raw const *destroyed,
            }
        });
        assert_eq!(reached.as_ref().next.cell_address(), Some(reached.cast()));
        assert_eq!(cell::heap_of(reached), heap);
        let unreached = new_cell();
        root.as_ref().next.set(reached);
        let root_handle = capi::gc_root_create(root.as_ptr().cast());
        let weak_reached = WeakImpl::for_cell(reached.cast());
        let weak_unreached = WeakImpl::for_cell(unreached.cast());
        assert_eq!(weak_unreached.cell(), Some(unreached.cast()));

        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        assert_eq!(destroyed.get(), 1);
        assert_eq!(weak_unreached.cell(), None);
        assert_eq!(weak_reached.cell(), Some(reached.cast()));

        capi::gc_root_destroy(root_handle);
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        assert_eq!(destroyed.get(), 3);
        assert_eq!(weak_reached.cell(), None);

        drop(weak_reached);
        drop(weak_unreached);
        capi::gc_heap_destroy(heap);
        allocator.destroy();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn libgc_api_test_a_cell_that_a_visited_word_refers_to_lives_where_it_is() {
    check_layout();
    let destroyed = Box::new(Cell::new(0));
    // SAFETY: The heap is used from this thread only, and destroyed before the allocators.
    unsafe {
        let heap = capi::gc_heap_create(gather_no_roots, core::ptr::null_mut(), false);
        capi::gc_heap_set_incremental_sweep_enabled(&*heap, false);
        capi::gc_heap_set_moves_everything_for_testing(&*heap, true);
        let movable_type = core::ptr::from_ref(&MOVABLE_TYPE_INFO).cast();
        let allocator = Allocator::new(&MOVABLE_TYPE_INFO, TestCell::NAME, movable_type);
        capi::gc_allocator_set_movable(allocator.as_raw());
        let word_allocator = Allocator::new(
            &WORD_TYPE_INFO,
            WordCell::NAME,
            core::ptr::from_ref(&WORD_TYPE_INFO).cast(),
        );
        capi::gc_allocator_set_traced_on_owner_thread_only(word_allocator.as_raw());
        let new_cell = || {
            cell::allocate_with(heap, &allocator, |_| TestCell {
                header: CellHeader::new(),
                next: TestMember(Cell::new(0)),
                destroyed: &raw const *destroyed,
            })
        };

        let by_member = new_cell();
        let by_word = new_cell();
        let member_holder = new_cell();
        member_holder.as_ref().next.set(by_member);
        let word_holder = cell::allocate_with(heap, &word_allocator, |_| WordCell {
            header: CellHeader::new(),
            word: Cell::new(by_word.as_ptr().expose_provenance()),
        });
        let member_root = capi::gc_root_create(member_holder.as_ptr().cast());
        let word_root = capi::gc_root_create(word_holder.as_ptr().cast());
        let weak_by_member = WeakImpl::for_cell(by_member.cast());
        let weak_by_word = WeakImpl::for_cell(by_word.cast());

        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        // The collection moved the cell that only a member refers to, so it moves what it can.
        assert!(weak_by_member.cell().is_some_and(|cell| cell != by_member.cast()));
        assert_eq!(weak_by_word.cell(), Some(by_word.cast()));
        assert_eq!(destroyed.get(), 0);

        word_holder.as_ref().word.set(0);
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        assert_eq!(weak_by_word.cell(), None);
        assert_eq!(destroyed.get(), 1);

        capi::gc_root_destroy(member_root);
        capi::gc_root_destroy(word_root);
        drop(weak_by_member);
        drop(weak_by_word);
        capi::gc_heap_destroy(heap);
        allocator.destroy();
        word_allocator.destroy();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn libgc_api_test_forwarding_across_blocks_and_allocators() {
    check_layout();
    let destroyed = Box::new(Cell::new(0));
    // SAFETY: Only this thread uses the heap. The roots keep the chain live, and the weak pointers are dropped
    //         before the heap, which in turn is destroyed before either allocator.
    unsafe {
        let heap = capi::gc_heap_create(gather_no_roots, core::ptr::null_mut(), false);
        capi::gc_heap_set_incremental_sweep_enabled(&*heap, false);
        capi::gc_heap_set_moves_everything_for_testing(&*heap, true);
        let allocators = [&TYPE_INFO, &MOVABLE_TYPE_INFO].map(|info| {
            let allocator = Allocator::new(info, TestCell::NAME, core::ptr::from_ref(info).cast());
            capi::gc_allocator_set_movable(allocator.as_raw());
            allocator
        });

        // Interleave dead slots and pinned roots with a chain long enough to span several blocks of each allocator.
        const COUNT: usize = 4096;
        let mut roots = Vec::new();
        let mut chain = Vec::new();
        let mut head = None;
        capi::gc_heap_defer_gc(&*heap);
        for i in 1..=COUNT {
            let cell = cell::allocate_with(heap, &allocators[i % 2], |_| TestCell {
                header: CellHeader::new(),
                next: TestMember(Cell::new(0)),
                destroyed: &raw const *destroyed,
            });
            if i % 3 == 0 {
                continue;
            }
            if let Some(previous) = head {
                cell.as_ref().next.set(previous);
            }
            head = Some(cell);
            let pinned = i == COUNT || i % 31 == 0;
            if pinned {
                roots.push(capi::gc_root_create(cell.as_ptr().cast()));
            }
            chain.push((WeakImpl::for_cell(cell.cast()), pinned));
        }
        capi::gc_heap_undefer_gc(&*heap);

        for _ in 0..2 {
            let before: Vec<_> = chain.iter().map(|(weak, _)| weak.cell().unwrap().addr()).collect();
            capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
            assert_eq!(destroyed.get() as usize, COUNT / 3);
            let mut next = head.map(NonNull::cast);
            for ((weak, pinned), old_address) in chain.iter().zip(before).rev() {
                let current = weak.cell().unwrap();
                assert_eq!(Some(current), next);
                assert_eq!(current.addr() == old_address, *pinned);
                next = current.cast::<TestCell>().as_ref().next.cell_address();
            }
            assert!(next.is_none());
        }

        for root in roots {
            capi::gc_root_destroy(root);
        }
        drop(chain);
        capi::gc_heap_destroy(heap);
        assert_eq!(destroyed.get() as usize, COUNT);
        for allocator in allocators {
            allocator.destroy();
        }
    }
}

/// The collector keeps the total of the external memory of the old cells that start on each card, which moves with none
/// of them, so the minor collection after a move has to measure them again, and only that one.
#[unsafe(no_mangle)]
pub extern "C" fn libgc_api_test_moved_cells_have_their_external_memory_measured_again() {
    check_layout();
    let destroyed = Box::new(Cell::new(0));
    // SAFETY: Only this thread uses the heap. The root keeps the chain live, and the heap is destroyed before the
    //         allocator.
    unsafe {
        let heap = capi::gc_heap_create(gather_no_roots, core::ptr::null_mut(), false);
        capi::gc_heap_set_incremental_sweep_enabled(&*heap, false);
        capi::gc_heap_set_moves_everything_for_testing(&*heap, false);
        let type_info = core::ptr::from_ref(&MEASURED_TYPE_INFO).cast();
        let allocator = Allocator::new(&MEASURED_TYPE_INFO, TestCell::NAME, type_info);
        capi::gc_allocator_set_movable(allocator.as_raw());
        capi::gc_allocator_set_has_write_barriers(allocator.as_raw(), 0);

        // Long enough to span several blocks, all of whose cards have to be invalidated.
        const COUNT: usize = 2048;
        capi::gc_heap_defer_gc(&*heap);
        let mut head: Option<NonNull<TestCell>> = None;
        for _ in 0..COUNT {
            let cell = cell::allocate_with(heap, &allocator, |_| TestCell {
                header: CellHeader::new(),
                next: TestMember(Cell::new(0)),
                destroyed: &raw const *destroyed,
            });
            if let Some(previous) = head {
                cell.as_ref().next.set(previous);
            }
            head = Some(cell);
        }
        let head = head.unwrap();
        let root = capi::gc_root_create(head.as_ptr().cast());
        let second = WeakImpl::for_cell(head.as_ref().next.cell_address().unwrap());
        capi::gc_heap_undefer_gc(&*heap);

        let collect_young_and_count_measurements = || {
            MEASUREMENTS.store(0, Ordering::Relaxed);
            capi::gc_heap_collect_garbage(&*heap, capi::GC_COLLECTION_TYPE_COLLECT_YOUNG_GARBAGE, false);
            MEASUREMENTS.load(Ordering::Relaxed)
        };
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        assert_eq!(collect_young_and_count_measurements(), 0);

        let old_address = second.cell().unwrap();
        capi::gc_heap_set_moves_everything_for_testing(&*heap, true);
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        capi::gc_heap_set_moves_everything_for_testing(&*heap, false);
        assert!(second.cell().unwrap() != old_address);
        assert_eq!(collect_young_and_count_measurements(), COUNT);
        assert_eq!(collect_young_and_count_measurements(), 0);

        capi::gc_root_destroy(root);
        drop(second);
        capi::gc_heap_destroy(heap);
        assert_eq!(destroyed.get() as usize, COUNT);
        allocator.destroy();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn libgc_api_test_walks_leave_out_dead_cells_and_collect_nothing() {
    check_layout();
    let destroyed = Box::new(Cell::new(0));
    // SAFETY: Only this thread uses the heap, and it is destroyed before the allocators. What is used of it after a
    //         collection is reachable from the root, but for the address of a dead cell, which is only compared.
    unsafe {
        let heap = capi::gc_heap_create(gather_no_roots, core::ptr::null_mut(), false);
        let allocator = Allocator::new(&TYPE_INFO, TestCell::NAME, core::ptr::from_ref(&TYPE_INFO).cast());
        let word_type = core::ptr::from_ref(&WORD_TYPE_INFO).cast();
        let word_allocator = Allocator::new(&WORD_TYPE_INFO, WordCell::NAME, word_type);
        capi::gc_allocator_set_traced_on_owner_thread_only(word_allocator.as_raw());
        let new_cell = || {
            cell::allocate_with(heap, &allocator, |_| TestCell {
                header: CellHeader::new(),
                next: TestMember(Cell::new(0)),
                destroyed: &raw const *destroyed,
            })
        };
        let cells_of_heap = || {
            let mut cells = Vec::new();
            walk::for_each_cell(&*heap, |cell| cells.push(cell));
            cells.sort();
            cells
        };
        let edges_of = |cell: NonNull<c_void>| {
            let mut edges = Vec::new();
            walk::for_each_edge_of(cell, |edge| edges.push(edge));
            edges
        };

        let word_holder = cell::allocate_with(heap, &word_allocator, |_| WordCell {
            header: CellHeader::new(),
            word: Cell::new(0),
        });
        let word_holder_root = capi::gc_root_create(word_holder.as_ptr().cast());
        let rooted = new_cell();
        let root = capi::gc_root_create(rooted.as_ptr().cast());
        let dead = new_cell();
        let reached = new_cell();
        rooted.as_ref().next.set(reached);
        word_holder.as_ref().word.set(reached.as_ptr().expose_provenance());
        let mut live = vec![word_holder.cast::<c_void>(), rooted.cast(), reached.cast()];
        live.sort();

        let mut roots_to_release = [dead, reached]
            .map(|cell| capi::gc_root_create(cell.as_ptr().cast()))
            .to_vec();
        walk::for_each_explicit_root(&*heap, |_, description| {
            for root in roots_to_release.drain(..) {
                capi::gc_root_destroy(root);
            }
            assert!(description.starts_with("Root "), "{description}");
        });

        let mut roots = Vec::new();
        walk::for_each_explicit_root(&*heap, |cell, description| {
            assert!(description.starts_with("Root "), "{description}");
            roots.push(cell);
        });
        roots.sort();
        let mut rooted_cells = vec![word_holder.cast::<c_void>(), rooted.cast()];
        rooted_cells.sort();
        assert_eq!(roots, rooted_cells);
        assert_eq!(edges_of(rooted.cast()), [reached.cast()]);
        assert_eq!(edges_of(word_holder.cast()), [reached.cast()]);
        assert_eq!(edges_of(reached.cast()), []);

        // The deferral keeps the sweep of the collection from finishing, as it would in code that looks at a heap more
        // than once.
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        capi::gc_heap_defer_gc(&*heap);
        assert_eq!(destroyed.get(), 0);
        assert_eq!(cells_of_heap(), live);
        word_holder.as_ref().word.set(dead.as_ptr().expose_provenance());
        assert_eq!(edges_of(word_holder.cast()), []);
        word_holder.as_ref().word.set(0);
        live.push(new_cell().cast());
        live.sort();
        assert_eq!(cells_of_heap(), live);
        capi::gc_heap_undefer_gc(&*heap);
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        capi::gc_heap_collect_garbage_without_scanning_the_stack(&*heap);
        assert_eq!(destroyed.get(), 2);

        let garbage = new_cell();
        let before = cells_of_heap();
        assert!(before.contains(&garbage.cast()));
        let mut visited = Vec::new();
        capi::gc_heap_set_should_collect_on_every_allocation(&*heap, true);
        walk::for_each_cell(&*heap, |cell| {
            new_cell();
            assert_eq!(destroyed.get(), 2);
            visited.push(cell);
        });
        capi::gc_heap_set_should_collect_on_every_allocation(&*heap, false);
        visited.sort();
        assert_eq!(visited, before);

        capi::gc_root_destroy(root);
        capi::gc_root_destroy(word_holder_root);
        capi::gc_heap_destroy(heap);
        allocator.destroy();
        word_allocator.destroy();
    }
}
