/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::marker::PhantomData;
use core::mem::offset_of;
use core::ptr::NonNull;
use std::collections::HashMap;

use libgc_api::capi::{self, GCAllocator, GCGatherRootsCallback, GCHeap, GCLayout};
pub use libgc_api::cell::InlineAllocationInfo;
use libgc_api::layout::MIN_CELL_SIZE;

use super::class::{BLOCK_CLASS_OFFSET, BLOCK_CLASS_TAIL_TAG, BLOCK_SIZE, CellTypeInfo, Class, GcCell};
use super::class_id::{CLASS_COUNT, ClassId};
use super::defer_gc::DeferGc;
use crate::build_configuration::HEAP_REGION_OFFSET_MASK;
use crate::layout::cell::{CellHeader, Gc};

/// A LibGC heap, with one allocator per class of cell.
///
/// Cells are taken from the local free lists of the allocators in the heap without a call into LibGC whenever the heap
/// does not have to collect garbage (see gc_heap_allocator_local_free_list()).
pub struct Heap {
    raw: NonNull<GCHeap>,
    allocators: [Cell<Option<HeapAllocator>>; CLASS_COUNT],
    /// The allocators of the classes that have no id of their own, the classes derived at run time and the classes
    /// of an embedder's cells, by the address of their class.
    runtime_class_allocators: RefCell<HashMap<usize, HeapAllocator, foldhash::fast::RandomState>>,
    /// The allocators that the classes extending a class share, by the address of that class.
    shared_class_allocators: RefCell<HashMap<usize, SharedClassAllocator, foldhash::fast::RandomState>>,
    /// The size classes of each class, by class id, out of line, as few classes have any.
    size_class_tables: Box<[OnceCell<SizeClassTable>; CLASS_COUNT]>,
    /// The allocator of large cells of each class, by class id, out of line, as few classes have any.
    large_allocators: Box<[OnceCell<LargeAllocator>; CLASS_COUNT]>,
    inline_allocation_info: InlineAllocationInfo,
    /// LibGC's count of deferrals, and the work waiting for it to reach zero.
    deferrals: NonNull<usize>,
    deferred_work: NonNull<u8>,
}

/// An allocator that classes extending a class share, whose cells each keep their class in the word after them (see
/// `class_at`), with the type info of those larger cells, which has to outlive the allocator.
struct SharedClassAllocator {
    allocator: HeapAllocator,
    _type_info: Box<CellTypeInfo>,
}

/// The size classes of a class, with the type infos their blocks dispatch through, which have to outlive the
/// allocators.
struct SizeClassTable {
    size_classes: Box<[SizeClass]>,
    _type_infos: Box<[CellTypeInfo]>,
}

/// An allocator of a heap, with the address of its local free list in the heap, which is null if every cell has to be
/// allocated through LibGC.
#[derive(Clone, Copy)]
struct HeapAllocator {
    raw: NonNull<GCAllocator>,
    local_free_list: *mut c_void,
}

impl HeapAllocator {
    fn local_free_list(self) -> Option<NonNull<c_void>> {
        NonNull::new(self.local_free_list)
    }
}

/// The allocator that the cells of a class derived at run time come from: one that the class shares with the other
/// classes of its layout, or for the class of an embedder's cells, one of its own, as each C++ class that declares
/// GC_DECLARE_ALLOCATOR has. It belongs to the heap that created it and lives as long as it.
#[derive(Clone, Copy)]
pub struct RuntimeClassAllocator {
    class: &'static Class,
    allocator: HeapAllocator,
    /// Whether the allocator is shared with other classes, so that each cell keeps its class in the word after it.
    class_in_tail: bool,
}

impl RuntimeClassAllocator {
    pub fn class(&self) -> &'static Class {
        self.class
    }

    /// The allocator's local free cells, for code that allocates its cells itself.
    pub fn local_free_list(&self) -> Option<NonNull<c_void>> {
        self.allocator.local_free_list()
    }
}

impl PartialEq for RuntimeClassAllocator {
    fn eq(&self, other: &Self) -> bool {
        self.allocator.raw == other.allocator.raw
    }
}

impl Eq for RuntimeClassAllocator {}

/// The allocator of the large cells of a class, see gc_allocator_set_large(), with the type info it was created with.
struct LargeAllocator {
    allocator: HeapAllocator,
    _type_info: Box<CellTypeInfo>,
}

/// One size class of a class whose cells end in a variable-size part, like an array of trailing values: an allocator of
/// its own, whose cells are larger than the type of the class. It belongs to the heap that created it and lives as long
/// as it. LibGC dispatches through the class's type info with the size class's cell size, so gc_cell_type_info() of
/// such a cell is not the type info of its class.
#[derive(Clone, Copy)]
struct SizeClass {
    cell_size: u32,
    allocator: HeapAllocator,
}

/// A size class of the class of T, which only Heap::size_classes() hands out. The type stands for what allocating a T
/// in it relies on, so that no allocation has to check it: its cells are Ts with a whole number of words after them.
#[repr(transparent)]
pub struct SizeClassAllocator<T> {
    size_class: SizeClass,
    cell: PhantomData<fn() -> T>,
}

impl<T> Clone for SizeClassAllocator<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for SizeClassAllocator<T> {}

impl<T> SizeClassAllocator<T> {
    /// The size of each cell, including the part beyond the T.
    pub fn cell_size(&self) -> u32 {
        self.size_class.cell_size
    }

    /// The allocator's local free cells, for code that allocates its cells itself.
    pub fn local_free_list(&self) -> Option<NonNull<c_void>> {
        self.size_class.allocator.local_free_list()
    }
}

/// All allocations count towards the next collection. Only ordinary cells can trigger one.
#[derive(Clone, Copy)]
enum AllocationKind<'a> {
    Cell(&'a DeferGc<'a>),
    /// A complete cell whose tail only needs copies of a value.
    BuiltCell,
    Storage,
}

impl Heap {
    /// Creates a heap that calls `gather_roots` with `context` whenever it gathers its roots. A heap that becomes the
    /// default of its thread is the one GC::Heap::the() returns to C++ code on that thread.
    ///
    /// # Safety
    ///
    /// `context` must stay valid for as long as the heap exists, including while it is being destroyed.
    pub unsafe fn new(gather_roots: GCGatherRootsCallback, context: *mut c_void, become_thread_default: bool) -> Self {
        let layout = check_layout();
        crate::layout_forward::initialize_heap_region_base();
        // SAFETY: The caller keeps the context alive for the heap's lifetime.
        let raw = unsafe { capi::gc_heap_create(gather_roots, context, become_thread_default) };
        let raw = NonNull::new(raw).expect("LibGC creates the heap");
        let (mut deferrals, mut deferred_work) = (core::ptr::null_mut(), core::ptr::null_mut());
        // SAFETY: LibGC just created the heap.
        capi::gc_heap_deferral_state(unsafe { raw.as_ref() }, &mut deferrals, &mut deferred_work);
        Self {
            raw,
            allocators: [const { Cell::new(None) }; CLASS_COUNT],
            runtime_class_allocators: RefCell::default(),
            shared_class_allocators: RefCell::default(),
            size_class_tables: Box::new([const { OnceCell::new() }; CLASS_COUNT]),
            large_allocators: Box::new([const { OnceCell::new() }; CLASS_COUNT]),
            inline_allocation_info: InlineAllocationInfo::new(raw, &layout),
            deferrals: NonNull::new(deferrals).expect("LibGC counts deferrals"),
            deferred_work: NonNull::new(deferred_work).expect("LibGC tracks deferred work"),
        }
    }

    pub fn inline_allocation_info(&self) -> InlineAllocationInfo {
        self.inline_allocation_info
    }

    /// The local free cells of the allocator of `class`, for code that allocates its cells itself.
    pub fn local_free_list_of(&self, class: &'static Class) -> Option<NonNull<c_void>> {
        assert!(
            !class.shares_allocator(),
            "a {} keeps its class after it, which only Heap::allocate() writes",
            class.name
        );
        self.allocator_for(class).local_free_list()
    }

    pub fn raw(&self) -> *mut GCHeap {
        self.raw.as_ptr()
    }

    /// LibGC's heap, for the functions of its C API that only need it to be live.
    #[inline]
    pub fn handle(&self) -> &GCHeap {
        // SAFETY: This owns the heap, which stays live for as long as this does.
        unsafe { self.raw.as_ref() }
    }

    /// GC::Heap::defer_gc(), without a call into LibGC.
    #[inline]
    pub(super) fn defer_gc(&self) {
        // SAFETY: The count is a field of the live heap, which only this thread uses.
        unsafe { *self.deferrals.as_ptr() += 1 };
    }

    /// GC::Heap::undefer_gc(), without a call into LibGC unless the last deferral has work to do.
    #[inline]
    pub(super) fn undefer_gc(&self) {
        // SAFETY: The count and the deferred work are fields of the live heap, which only this thread uses.
        unsafe {
            let deferrals = self.deferrals.as_ptr();
            debug_assert!(*deferrals > 0);
            if *deferrals == 1 && *self.deferred_work.as_ptr() != 0 {
                capi::gc_heap_undefer_gc(self.handle());
            } else {
                *deferrals -= 1;
            }
        }
    }

    /// Like undefer_gc(), but leaves a collection that came due to the end of the next deferral, such as that of the next
    /// allocation.
    #[inline]
    pub(super) fn undefer_gc_without_collecting(&self) {
        // SAFETY: The count is a field of the live heap, which only this thread uses.
        unsafe {
            let deferrals = self.deferrals.as_ptr();
            debug_assert!(*deferrals > 0);
            *deferrals -= 1;
        }
    }

    /// Moves the cell that `build` returns into the heap, with collections deferred from before `build` runs until
    /// the cell is in the heap.
    pub fn allocate<T: GcCell>(&self, build: impl FnOnce(&DeferGc<'_>) -> T) -> Gc<T> {
        const { assert!(size_of::<T>() >= MIN_CELL_SIZE) };
        // SAFETY: The allocator is the one of the cell's static class, or the one that this class shares, whose cells
        //         keep the class in a word after the T.
        unsafe {
            self.allocate_cell(
                self.allocator_for(T::CLASS),
                T::CLASS,
                T::CLASS.shares_allocator(),
                build,
            )
        }
    }

    /// A cell that starts out as zeros, which `initialize` writes the beginning of. The caller has to give all of its
    /// fields values while `defer_gc` lives, or to end that with end_without_collecting() and never use the heap again.
    ///
    /// # Safety
    ///
    /// `initialize` has to write a header for the class of T.
    pub(crate) unsafe fn allocate_zeroed<T: GcCell>(
        &self,
        defer_gc: &DeferGc<'_>,
        initialize: impl FnOnce(*mut T),
    ) -> Gc<T> {
        const { assert!(size_of::<T>() >= MIN_CELL_SIZE) };
        let class = T::CLASS;
        let allocator = match class.id {
            ClassId::EmbedderCell => self.allocator_kept_by_class_address(class),
            _ => self.allocator_for(class),
        };
        let class_in_tail = class.shares_allocator();
        let cell_size = size_of::<T>() + if class_in_tail { size_of::<&'static Class>() } else { 0 };
        // SAFETY: The heap and the allocator are live, and the allocator hands out storage for a T, with a word after it
        //         for the class if classes share it.
        unsafe {
            let storage = self
                .take_from_local_free_list(allocator, cell_size, AllocationKind::Cell(defer_gc))
                .or_else(|| NonNull::new(capi::gc_heap_allocate_cell(self.raw.as_ptr(), allocator.raw.as_ptr())))
                .expect("LibGC allocates the cell")
                .cast::<T>();
            storage.write_bytes(0, 1);
            initialize(storage.as_ptr());
            if class_in_tail {
                storage.add(1).cast::<&'static Class>().write(class);
            }
            Gc::from_non_null(storage)
        }
    }

    /// Moves the cell of `class` that `build` returns into the storage of `allocator`, followed by the class if
    /// `class_in_tail`.
    ///
    /// # Safety
    ///
    /// The allocator must belong to this heap and hand out storage with the size of a T, and of a word after it if
    /// `class_in_tail`, and with the alignment of a T.
    #[inline(always)]
    unsafe fn allocate_cell<T: GcCell>(
        &self,
        allocator: HeapAllocator,
        class: &'static Class,
        class_in_tail: bool,
        build: impl FnOnce(&DeferGc<'_>) -> T,
    ) -> Gc<T> {
        let tail_size = if class_in_tail { size_of::<&'static Class>() } else { 0 };
        let initialize_tail = |tail: *mut u8| {
            if class_in_tail {
                // SAFETY: A cell of a shared allocator has room for its class right after the T, 8-byte aligned.
                unsafe { tail.cast::<&'static Class>().write(class) };
            }
        };
        let defer_gc = DeferGc::of_heap(self);
        let cell = build(&defer_gc);
        // SAFETY: Every cell starts with its header.
        debug_assert!(unsafe { (*core::ptr::from_ref(&cell).cast::<CellHeader>()).kind } == class.kind());
        // SAFETY: Guaranteed by the caller.
        unsafe {
            self.allocate_with(
                allocator,
                size_of::<T>() + tail_size,
                AllocationKind::Cell(&defer_gc),
                cell,
                initialize_tail,
            )
        }
    }

    /// allocate() into the storage of `allocator`, which was created for the class of the cell or a class it derives
    /// from.
    pub fn allocate_in<T: GcCell>(
        &self,
        allocator: RuntimeClassAllocator,
        build: impl FnOnce(&DeferGc<'_>) -> T,
    ) -> Gc<T> {
        assert!(
            allocator.class.type_info.cell_size as usize == size_of::<T>() && allocator.class.is_subclass_of(T::CLASS),
            "{} cells are not {}s",
            allocator.class.name,
            T::CLASS.name
        );
        // SAFETY: The allocator's cells have the size of a T, and its class extends T's, checked above.
        unsafe { self.allocate_in_allocator_of_subclass(allocator, build) }
    }

    /// allocate_in() for a caller that knows that the class of `allocator` has cells of the size of a T and extends
    /// the class of T, which allocate_in() checks by walking the chain of the class's parents.
    ///
    /// # Safety
    ///
    /// The class of `allocator` must have cells of the size of a T and extend the class of T.
    pub unsafe fn allocate_in_allocator_of_subclass<T: GcCell>(
        &self,
        allocator: RuntimeClassAllocator,
        build: impl FnOnce(&DeferGc<'_>) -> T,
    ) -> Gc<T> {
        debug_assert!(
            allocator.class.type_info.cell_size as usize == size_of::<T>() && allocator.class.is_subclass_of(T::CLASS)
        );
        // SAFETY: The allocator's cells have the size of a T, as the caller guarantees, and of the class after it if
        //         the allocator is shared, and T's alignment, as its class extends T's.
        unsafe { self.allocate_cell(allocator.allocator, allocator.class, allocator.class_in_tail, build) }
    }

    /// Move a fully constructed cell into the given size class and fill the remaining space
    /// with copies of `tail`. The cell is responsible for tracing its tail.
    pub fn allocate_with_size_class<T: GcCell, E: Copy>(
        &self,
        size_class: SizeClassAllocator<T>,
        cell: T,
        tail: E,
    ) -> Gc<T> {
        self.allocate_in_size_class(size_class, AllocationKind::BuiltCell, cell, &[], tail)
    }

    /// Allocate and initialize a cell with a tail of known values. The caller
    /// keeps GC deferred until the cell can trace the initialized slots.
    #[inline(always)]
    pub(crate) fn allocate_with_initial_values<T: GcCell, E: Copy>(
        &self,
        defer_gc: &DeferGc<'_>,
        size_class: SizeClassAllocator<T>,
        cell: T,
        initial: &[E],
        tail: E,
    ) -> Gc<T> {
        self.allocate_in_size_class(size_class, AllocationKind::Cell(defer_gc), cell, initial, tail)
    }

    /// allocate_with_size_class() for storage whose header the caller already built. Copy the initial
    /// values and fill only the remaining space. This never collects garbage, so storage can grow while
    /// its owner is between states nothing may observe, and callers can hold on to anything across the
    /// growth. It still counts towards the next collection, which the next allocation that may collect starts.
    #[inline(always)]
    pub fn allocate_storage_with_size_class<T: GcCell, E: Copy>(
        &self,
        size_class: SizeClassAllocator<T>,
        cell: T,
        initial: &[E],
        tail: E,
    ) -> Gc<T> {
        self.allocate_in_size_class(size_class, AllocationKind::Storage, cell, initial, tail)
    }

    #[inline(always)]
    fn allocate_in_size_class<T: GcCell, E: Copy>(
        &self,
        size_class: SizeClassAllocator<T>,
        kind: AllocationKind<'_>,
        cell: T,
        initial: &[E],
        tail: E,
    ) -> Gc<T> {
        const {
            assert!(
                size_of::<E>() == 8 && align_of::<E>() <= 8,
                "the tail is a whole number of 8-byte values, and starts 8-byte aligned"
            );
        }
        // SAFETY: Every cell starts with its header.
        debug_assert!(unsafe { (*core::ptr::from_ref(&cell).cast::<CellHeader>()).kind } == T::CLASS.kind());
        let cell_size = size_class.cell_size() as usize;
        let tail_size = cell_size - size_of::<T>();
        let count = tail_size / size_of::<E>();
        assert!(initial.len() <= count);
        let initialize_tail = |tail_start: *mut u8| {
            let tail_start = tail_start.cast::<E>();
            // SAFETY: The new tail has room for count values and cannot overlap the source.
            unsafe { core::ptr::copy_nonoverlapping(initial.as_ptr(), tail_start, initial.len()) };
            for index in initial.len()..count {
                // SAFETY: The cell has tail_size bytes beyond the T, which starts 8-byte aligned, as each class's size
                // is a multiple of 8.
                unsafe { tail_start.add(index).write(tail) };
            }
        };
        // SAFETY: The size class belongs to T, so its cells have room for a T and have its alignment, and the tail is a
        //         whole number of values.
        unsafe { self.allocate_with(size_class.size_class.allocator, cell_size, kind, cell, initialize_tail) }
    }

    /// # Safety
    ///
    /// The allocator must belong to this heap and hand out storage of `cell_size` bytes, at least the size of a T, with
    /// the alignment of a T, and `initialize_tail` must write every byte beyond the T without allocating or collecting.
    #[inline(always)]
    unsafe fn allocate_with<T: GcCell>(
        &self,
        allocator: HeapAllocator,
        cell_size: usize,
        kind: AllocationKind<'_>,
        cell: T,
        initialize_tail: impl FnOnce(*mut u8),
    ) -> Gc<T> {
        // SAFETY: The allocator belongs to this heap and hands out cells of cell_size bytes.
        let storage = unsafe { self.take_from_local_free_list(allocator, cell_size, kind) };
        // OPTIMIZATION: Moving an already built cell and filling its tail in local storage cannot
        //               allocate or collect. Keep the deferral when calling LibGC or when ending
        //               it might run work left pending by a block sweep (Heap::undefer_gc()).
        // SAFETY: As in undefer_gc(), this thread owns the live heap's deferred work flag.
        let defer_gc;
        let kind = if matches!(kind, AllocationKind::BuiltCell)
            && (storage.is_none() || unsafe { self.deferred_work.read() } != 0)
        {
            defer_gc = DeferGc::of_heap(self);
            AllocationKind::Cell(&defer_gc)
        } else {
            kind
        };
        match storage {
            // SAFETY: The storage is a cell of the allocator, so it has the size and the alignment the caller guarantees.
            Some(storage) => unsafe { Self::write_cell(storage.cast(), cell, initialize_tail) },
            // SAFETY: The caller's guarantees about the allocator and the tail pass on.
            None => unsafe { self.allocate_from_heap(allocator, kind, cell, initialize_tail) },
        }
    }

    /// Ordinary cells keep collections deferred through the write. Allocating storage never collects.
    ///
    /// # Safety
    ///
    /// As for allocate_with().
    unsafe fn allocate_from_heap<T: GcCell>(
        &self,
        allocator: HeapAllocator,
        kind: AllocationKind<'_>,
        cell: T,
        initialize_tail: impl FnOnce(*mut u8),
    ) -> Gc<T> {
        let raw = allocator.raw.as_ptr();
        // SAFETY: The heap and the allocator are live.
        let storage = unsafe {
            match kind {
                AllocationKind::Cell(_defer_gc) => capi::gc_heap_allocate_cell(self.raw.as_ptr(), raw),
                AllocationKind::BuiltCell => unreachable!("ordinary cells defer GC before calling LibGC"),
                AllocationKind::Storage => capi::gc_heap_allocate_storage_cell(self.raw.as_ptr(), raw),
            }
        };
        let storage = NonNull::new(storage).expect("LibGC allocates the cell").cast::<T>();
        // SAFETY: LibGC returned uninitialized storage of at least the size and the alignment of a T, as the caller
        // guarantees.
        unsafe { Self::write_cell(storage, cell, initialize_tail) }
    }

    /// Writes `cell` to `storage` and has `initialize_tail` write the rest of the cell.
    ///
    /// # Safety
    ///
    /// `storage` must be uninitialized storage of at least the size and the alignment of a T, which nothing can collect
    /// garbage before it is written, and `initialize_tail` must write every byte beyond the T.
    unsafe fn write_cell<T: GcCell>(storage: NonNull<T>, cell: T, initialize_tail: impl FnOnce(*mut u8)) -> Gc<T> {
        // SAFETY: The caller passes storage for a T with room for the tail.
        unsafe {
            storage.write(cell);
            initialize_tail(storage.as_ptr().cast::<u8>().add(size_of::<T>()));
        }
        let header = storage.cast::<CellHeader>();
        // SAFETY: Every cell starts with its header.
        unsafe {
            debug_assert!((*header.as_ptr()).class().is_subclass_of(T::CLASS));
            Gc::from_non_null(storage)
        }
    }

    /// Takes a local free cell unless LibGC has to collect garbage first or refill the allocator.
    /// These cells are in blocks that are swept already, so they never need marking.
    ///
    /// # Safety
    ///
    /// The allocator must belong to this heap and hand out cells of `cell_size` bytes.
    #[inline(always)]
    unsafe fn take_from_local_free_list(
        &self,
        allocator: HeapAllocator,
        cell_size: usize,
        kind: AllocationKind<'_>,
    ) -> Option<NonNull<c_void>> {
        // SAFETY: Guaranteed by the caller.
        unsafe {
            self.inline_allocation_info.take_from_local_free_list(
                allocator.local_free_list()?,
                cell_size,
                !matches!(kind, AllocationKind::Storage),
            )
        }
    }

    /// # Safety
    ///
    /// The allocator must be live, not yet used and only hand out cells of this class, or of classes that have the
    /// layout and the trace of this one.
    unsafe fn configure_write_barriers(allocator: NonNull<GCAllocator>, class: &'static Class) {
        if class.has_write_barriers() {
            let values_offset = if class.id == ClassId::ValueStorage {
                crate::runtime::value_storage::VALUES_OFFSET as u32
            } else {
                0
            };
            // SAFETY: The allocator is new, the class barriers its stores, and ValueStorage initializes its
            //         entire tail with values, even beyond the number its owner uses.
            unsafe { capi::gc_allocator_set_has_write_barriers(allocator.as_ptr(), values_offset) };
        }
    }

    /// Creates an allocator of cells of `class` with `type_info`, whose blocks hold the class (see `class_of`), tagged
    /// if each cell keeps a class of its own in the word after it.
    ///
    /// # Safety
    ///
    /// The type info must outlive the allocator.
    unsafe fn create_allocator(
        &self,
        type_info: *const CellTypeInfo,
        class: &'static Class,
        class_in_tail: bool,
    ) -> HeapAllocator {
        let name = class.name;
        let mut foreign_type = core::ptr::from_ref(class).cast::<u8>();
        if class_in_tail {
            foreign_type = foreign_type.wrapping_add(BLOCK_CLASS_TAIL_TAG);
        }
        // SAFETY: The caller keeps the type info alive for as long as the allocator, and the class lives forever.
        let raw =
            unsafe { capi::gc_allocator_create(type_info, name.as_ptr().cast(), name.len(), foreign_type.cast()) };
        let raw = NonNull::new(raw).expect("LibGC creates the allocator");
        if class.is_traced_on_owner_thread_only() {
            // SAFETY: The allocator is live and has not allocated yet.
            unsafe { capi::gc_allocator_set_traced_on_owner_thread_only(raw.as_ptr()) };
        }
        // SAFETY: The allocator is new. The classes that share one have the layout and the trace of `class`.
        unsafe { Self::configure_write_barriers(raw, class) };
        // NB: The classes that share an allocator are never movable, even if the class they extend is.
        if class.is_movable() && !class_in_tail {
            // SAFETY: The allocator is live and has not allocated yet.
            unsafe { capi::gc_allocator_set_movable(raw.as_ptr()) };
        }
        // SAFETY: The heap and the allocator are live.
        let local_free_list = unsafe { capi::gc_heap_allocator_local_free_list(self.raw.as_ptr(), raw.as_ptr()) };
        HeapAllocator { raw, local_free_list }
    }

    /// The allocator of `class`, a class derived at run time that shares the allocator of `allocating_class`, a class it
    /// extends, with the other classes that do: each cell keeps its class in the word after it (see `class_at`).
    pub fn shared_runtime_class_allocator(
        &self,
        allocating_class: &'static Class,
        class: &'static Class,
    ) -> RuntimeClassAllocator {
        assert!(
            class.is_derived_at_run_time()
                && class.is_subclass_of(allocating_class)
                && class.type_info.cell_size == allocating_class.type_info.cell_size
                && allocating_class.type_info.alignment as usize <= size_of::<&'static Class>(),
            "{} cannot share the allocator of {}",
            class.name,
            allocating_class.name
        );
        assert!(
            !class.is_traced_on_owner_thread_only() || allocating_class.is_traced_on_owner_thread_only(),
            "{} is traced on the owner thread only, unlike the allocator of {} it shares",
            class.name,
            allocating_class.name
        );
        RuntimeClassAllocator {
            class,
            allocator: self.shared_allocator_of(allocating_class),
            class_in_tail: true,
        }
    }

    /// The allocator that the classes with the layout of `allocating_class` share, which the first call for the class
    /// creates. Its cells have a word more than those of the class, for the class of each cell.
    fn shared_allocator_of(&self, allocating_class: &'static Class) -> HeapAllocator {
        self.shared_class_allocators
            .borrow_mut()
            .entry(core::ptr::from_ref(allocating_class) as usize)
            .or_insert_with(|| {
                let type_info = Box::new(CellTypeInfo {
                    cell_size: allocating_class.type_info.cell_size + size_of::<&'static Class>() as u32,
                    ..allocating_class.type_info
                });
                // SAFETY: The box keeps the type info alive for as long as the allocator.
                let allocator = unsafe { self.create_allocator(&raw const *type_info, allocating_class, true) };
                SharedClassAllocator {
                    allocator,
                    _type_info: type_info,
                }
            })
            .allocator
    }

    /// The allocator of `class`, the class of an embedder's cells, which the first call for the class creates. Such
    /// classes all have ClassId::EmbedderCell, so each has an allocator of its own, kept by its address.
    pub fn embedder_class_allocator(&self, class: &'static Class) -> RuntimeClassAllocator {
        assert!(
            class.id == ClassId::EmbedderCell && class.parent.is_none(),
            "{} is not the class of an embedder's cells",
            class.name
        );
        RuntimeClassAllocator {
            class,
            allocator: self.allocator_kept_by_class_address(class),
            class_in_tail: false,
        }
    }

    fn allocator_kept_by_class_address(&self, class: &'static Class) -> HeapAllocator {
        *self
            .runtime_class_allocators
            .borrow_mut()
            .entry(core::ptr::from_ref(class) as usize)
            // SAFETY: The class and its name live as long as the process, so they outlive the allocator.
            .or_insert_with(|| unsafe { self.create_allocator(&raw const class.type_info, class, false) })
    }

    /// The size classes of the class of T, whose cells have `cell_sizes` bytes, in that order, which the first call for
    /// the class creates. A class has one set of size classes, so every call for it passes the same sizes.
    #[inline(always)]
    pub fn size_classes<T: GcCell>(&self, cell_sizes: &[u32]) -> &[SizeClassAllocator<T>] {
        const { assert!(size_of::<T>().is_multiple_of(8), "the tail starts 8-byte aligned") };
        let class = T::CLASS;
        let slot = &self.size_class_tables[class.id as usize];
        // OPTIMIZATION: Only set up the initializer on the first allocation for this class.
        let table = match slot.get() {
            Some(table) => table,
            None => slot.get_or_init(|| self.create_size_classes(class, size_of::<T>(), cell_sizes)),
        };
        debug_assert!(
            table
                .size_classes
                .iter()
                .map(|size_class| size_class.cell_size)
                .eq(cell_sizes.iter().copied())
        );
        let size_classes: *const [SizeClass] = &raw const *table.size_classes;
        // SAFETY: SizeClassAllocator<T> is a transparent SizeClass. Only the class of T has its ID among the classes that
        //         create_size_classes() accepts, which checked that the cells of the table are Ts with room after them.
        unsafe { &*(size_classes as *const [SizeClassAllocator<T>]) }
    }

    #[cold]
    fn create_size_classes(
        &self,
        class: &'static Class,
        size_of_cell_type: usize,
        cell_sizes: &[u32],
    ) -> SizeClassTable {
        assert!(
            class.type_info.cell_size as usize == size_of_cell_type,
            "the cells of {} have another size than their type",
            class.name
        );
        assert!(
            !class.is_derived_at_run_time(),
            "a class derived at run time shares the id of {}",
            class.name
        );
        assert!(
            !class.shares_allocator(),
            "{} shares an allocator, whose cells all have one size",
            class.name
        );
        assert!(
            class.id != ClassId::EmbedderCell,
            "the class of an embedder's cells, {}, shares its id",
            class.name
        );
        let type_infos: Box<[CellTypeInfo]> = cell_sizes
            .iter()
            .map(|&cell_size| {
                assert!(
                    cell_size >= class.type_info.cell_size && cell_size.is_multiple_of(8),
                    "a size class of {} has cells of {cell_size} bytes",
                    class.name
                );
                CellTypeInfo {
                    cell_size,
                    ..class.type_info
                }
            })
            .collect();
        let size_classes = type_infos
            .iter()
            .map(|type_info| SizeClass {
                cell_size: type_info.cell_size,
                // SAFETY: The heap destroys the allocator before the type info, and the class name is static.
                allocator: unsafe { self.create_allocator(type_info, class, false) },
            })
            .collect();
        SizeClassTable {
            size_classes,
            _type_infos: type_infos,
        }
    }

    /// Allocates a large cell of `T`'s class, with `size` bytes as returned by gc_large_cell_capacity().
    /// Fills the space after `cell` with copies of `tail`. It never collects
    /// garbage, as gc_heap_allocate_large_storage_cell() says, and never moves.
    pub fn allocate_large_storage<T: GcCell, E: Copy>(&self, size: usize, cell: T, tail: E) -> Gc<T> {
        const {
            assert!(
                size_of::<E>() > 0 && align_of::<E>() <= 8 && align_of::<T>() <= 8,
                "the tail starts 8-byte aligned"
            );
        }
        let class = T::CLASS;
        assert_eq!(capi::gc_large_cell_capacity(size), size);
        let tail_size = size - size_of::<T>();
        assert!(
            size_of::<T>().is_multiple_of(8) && tail_size.is_multiple_of(size_of::<E>()),
            "the tail of a large cell is a whole number of values"
        );
        let allocator = self.large_allocators[class.id as usize]
            .get_or_init(|| self.create_large_allocator(class))
            .allocator;
        // SAFETY: The heap and the allocator are live, and the allocator hands out large cells.
        let storage =
            unsafe { capi::gc_heap_allocate_large_storage_cell(self.raw.as_ptr(), allocator.raw.as_ptr(), size) };
        let storage = NonNull::new(storage).expect("LibGC allocates the cell").cast::<T>();
        let initialize_tail = |tail_start: *mut u8| {
            let tail_start = tail_start.cast::<E>();
            for index in 0..tail_size / size_of::<E>() {
                // SAFETY: The cell has tail_size bytes beyond the T, which starts 8-byte aligned.
                unsafe { tail_start.add(index).write(tail) };
            }
        };
        // SAFETY: LibGC returned uninitialized storage of `size` bytes, aligned for any cell, and the tail initializer
        //         writes every byte beyond the T.
        unsafe { Self::write_cell(storage, cell, initialize_tail) }
    }

    /// Tries to grow or shrink a large storage cell in place. A size of zero releases it.
    ///
    /// # Safety
    ///
    /// The cell must belong to this heap and need no destruction, finalization or external memory accounting.
    /// The size must be zero or a result of gc_large_cell_capacity(). The caller must initialize any new space
    /// before a collection and never use the released portion again, even through interior pointers.
    pub(crate) unsafe fn try_resize_large_storage<T: GcCell>(&self, storage: Gc<T>, new_size: usize) -> bool {
        // SAFETY: Forwarded from the caller.
        unsafe { capi::gc_heap_try_resize_large_storage_cell(self.raw.as_ptr(), storage.as_ptr().cast(), new_size) }
    }

    #[cold]
    fn create_large_allocator(&self, class: &'static Class) -> LargeAllocator {
        assert!(
            !class.is_derived_at_run_time() && !class.shares_allocator() && class.id != ClassId::EmbedderCell,
            "{} has large cells of its own",
            class.name
        );
        // NB: A large cell allocator's cell size is a minimum. Its fixed part can be smaller than MIN_CELL_SIZE.
        let type_info = Box::new(CellTypeInfo {
            cell_size: class.type_info.cell_size.max(MIN_CELL_SIZE as u32),
            ..class.type_info
        });
        let name = class.name;
        // SAFETY: The heap destroys the allocator before the type info, and the class lives forever.
        let raw = unsafe {
            capi::gc_allocator_create(
                &raw const *type_info,
                name.as_ptr().cast(),
                name.len(),
                core::ptr::from_ref(class).cast(),
            )
        };
        let raw = NonNull::new(raw).expect("LibGC creates the allocator");
        // SAFETY: The allocator is live and has not allocated yet.
        unsafe {
            if class.is_traced_on_owner_thread_only() {
                capi::gc_allocator_set_traced_on_owner_thread_only(raw.as_ptr());
            }
            capi::gc_allocator_set_large(raw.as_ptr());
            Self::configure_write_barriers(raw, class);
        }
        LargeAllocator {
            allocator: HeapAllocator {
                raw,
                local_free_list: core::ptr::null_mut(),
            },
            _type_info: type_info,
        }
    }

    #[inline(always)]
    fn allocator_for(&self, class: &'static Class) -> HeapAllocator {
        let slot = &self.allocators[class.id as usize];
        if let Some(allocator) = slot.get() {
            return allocator;
        }
        assert!(
            class.id != ClassId::EmbedderCell,
            "the cells of an embedder class, {}, come from the allocator kept by its address",
            class.name
        );
        let allocator = if class.shares_allocator() {
            self.shared_allocator_of(class.allocating_class())
        } else {
            // SAFETY: The class and its name are static, so they outlive the allocator.
            unsafe { self.create_allocator(&raw const class.type_info, class, false) }
        };
        slot.set(Some(allocator));
        allocator
    }

    pub fn collect_garbage(&self) {
        capi::gc_heap_collect_garbage(self.handle(), capi::GC_COLLECTION_TYPE_COLLECT_GARBAGE, false);
    }

    pub fn collect_young_garbage(&self) {
        capi::gc_heap_collect_garbage(self.handle(), capi::GC_COLLECTION_TYPE_COLLECT_YOUNG_GARBAGE, false);
    }

    /// Collects garbage without scanning the stack, so that only roots keep cells alive, and cells may move.
    ///
    /// # Safety
    ///
    /// The caller, and every frame above it, must hold no cell that is not rooted, since such a cell may be collected
    /// or moved.
    pub unsafe fn collect_garbage_without_scanning_the_stack(&self) {
        // SAFETY: The caller vouches that the stack holds no cell that is not rooted.
        unsafe { capi::gc_heap_collect_garbage_without_scanning_the_stack(self.handle()) };
    }

    /// Whether LIBGC_MOVE_EVERYTHING has collections that do not scan the stack move every cell they can, which test
    /// runners use to collect that way where they safely can.
    pub fn moves_everything() -> bool {
        capi::gc_heap_moves_everything()
    }

    /// Has the collections of this heap that do not scan the stack move every cell they can, or not, for tests.
    pub fn set_moves_everything_for_testing(&self, moves_everything: bool) {
        capi::gc_heap_set_moves_everything_for_testing(self.handle(), moves_everything);
    }

    /// Calls `callback` with `context` during every collection, after marking and finalization and before dead cells
    /// are swept, so that weak holders can drop the cells whose mark is clear.
    ///
    /// # Safety
    ///
    /// `context` must stay valid for as long as the heap exists, including while it is being destroyed.
    pub unsafe fn register_sweep_callback(&self, callback: capi::GCCallback, context: *mut c_void) {
        // SAFETY: The heap is live, and the caller keeps the context alive for its lifetime.
        unsafe { capi::gc_heap_register_sweep_callback(self.raw.as_ptr(), callback, context) };
    }

    /// Calls `callback` with `context` before every collection that a timer starts, when it is still safe to allocate.
    ///
    /// # Safety
    ///
    /// `context` must stay valid for as long as the heap exists.
    pub unsafe fn register_before_timer_collection_callback(&self, callback: capi::GCCallback, context: *mut c_void) {
        // SAFETY: The heap is live, and the caller keeps the context alive for its lifetime.
        unsafe { capi::gc_heap_register_before_timer_collection_callback(self.raw.as_ptr(), callback, context) };
    }

    /// Calls `callback` with `context` once the collection in progress is over, when it is safe to allocate again.
    ///
    /// # Safety
    ///
    /// `context` must stay valid until the callback has run.
    pub unsafe fn enqueue_post_gc_task(&self, callback: capi::GCCallback, context: *mut c_void) {
        // SAFETY: The heap is live, and the caller keeps the context alive until the task runs.
        unsafe { capi::gc_heap_enqueue_post_gc_task(self.raw.as_ptr(), callback, context) };
    }

    /// Like enqueue_post_gc_task(), for a task that updates what still holds the old addresses of cells that the
    /// collection moved: it runs before every other post-GC task, which may use what it updates.
    ///
    /// # Safety
    ///
    /// `context` must stay valid until the callback has run.
    pub unsafe fn enqueue_post_move_task(&self, callback: capi::GCCallback, context: *mut c_void) {
        // SAFETY: The heap is live, and the caller keeps the context alive until the task runs.
        unsafe { capi::gc_heap_enqueue_post_move_task(self.raw.as_ptr(), callback, context) };
    }

    /// Counts memory a cell allocated outside the heap towards the next collection, which this may start.
    pub fn did_allocate_external_memory(&self, size: usize) {
        capi::gc_heap_did_allocate_external_memory(self.handle(), size);
    }

    pub fn did_free_external_memory(&self, size: usize) {
        capi::gc_heap_did_free_external_memory(self.handle(), size);
    }

    pub fn account_external_memory_change(&self, old_size: usize, new_size: usize) {
        if new_size > old_size {
            self.did_allocate_external_memory(new_size - old_size);
        } else if old_size > new_size {
            self.did_free_external_memory(old_size - new_size);
        }
    }

    /// Whether a full collection is marking all live cells.
    pub fn is_marking_for_full_collection(&self) -> bool {
        capi::gc_heap_is_marking_for_full_collection(self.handle())
    }

    /// Whether the collection that runs is there to give memory back to the system, for a process that is short of it.
    pub fn is_returning_memory_to_system(&self) -> bool {
        capi::gc_heap_is_returning_memory_to_system(self.handle())
    }

    pub fn should_collect_on_every_allocation(&self) -> bool {
        capi::gc_heap_should_collect_on_every_allocation(self.handle())
    }

    pub fn set_should_collect_on_every_allocation(&self, should_collect: bool) {
        capi::gc_heap_set_should_collect_on_every_allocation(self.handle(), should_collect);
    }

    /// Heap::uproot_cell(): has the next collection leave `cell` out of its roots, so that copies of it on the stack or
    /// in the registers of a running frame no longer keep it alive. A cell that something on the heap still points at
    /// stays alive.
    pub fn uproot_cell<T>(&self, cell: Gc<T>) {
        // SAFETY: The heap is live, and LibGC only keeps the cell's address until the next collection.
        unsafe { capi::gc_heap_uproot_cell(self.raw.as_ptr(), cell.as_ptr().cast()) };
    }

    /// The lowest and highest addresses of the stack of the thread that created the heap.
    pub fn stack_bounds(&self) -> (usize, usize) {
        let (mut base, mut top) = (0, 0);
        capi::gc_heap_stack_bounds(self.handle(), &mut base, &mut top);
        (base, top)
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        // SAFETY: This owns the heap. The allocators outlive it, as LibGC requires.
        unsafe {
            capi::gc_heap_destroy(self.raw.as_ptr());
            // NB: The classes that share an allocator each keep it by their id, and it is destroyed once, below.
            let shared = self.shared_class_allocators.get_mut();
            for allocator in self.allocators.iter().filter_map(Cell::get) {
                if !shared.values().any(|shared| shared.allocator.raw == allocator.raw) {
                    capi::gc_allocator_destroy(allocator.raw.as_ptr());
                }
            }
            for allocator in self.runtime_class_allocators.get_mut().values() {
                capi::gc_allocator_destroy(allocator.raw.as_ptr());
            }
            for shared in self.shared_class_allocators.get_mut().values() {
                capi::gc_allocator_destroy(shared.allocator.raw.as_ptr());
            }
            for table in self.size_class_tables.iter().filter_map(OnceCell::get) {
                for size_class in &table.size_classes {
                    capi::gc_allocator_destroy(size_class.allocator.raw.as_ptr());
                }
            }
            for large in self.large_allocators.iter().filter_map(OnceCell::get) {
                capi::gc_allocator_destroy(large.allocator.raw.as_ptr());
            }
        }
    }
}

// NB: The cell header the runtime reads is that of libgc_api, which checks it.
const _: () = assert!(
    offset_of!(CellHeader, identity_hash_state) == libgc_api::layout::CELL_IDENTITY_HASH_STATE_OFFSET
        && offset_of!(CellHeader, state) == libgc_api::layout::CELL_STATE_OFFSET
        && offset_of!(CellHeader, kind) == libgc_api::layout::CELL_KIND_OFFSET
);

/// Checks the layouts this crate mirrors against the LibGC it is linked with, and returns LibGC's layout.
fn check_layout() -> GCLayout {
    let layout = libgc_api::layout::check_layout();
    let expect = |what: &str, actual: u64, expected: u64| {
        assert!(
            actual == expected,
            "LibGC's {what} is {actual}, the Rust runtime expects {expected}"
        );
    };
    expect("block size", layout.block_size.into(), BLOCK_SIZE as u64);
    expect(
        "block foreign type offset",
        layout.block_foreign_type_offset.into(),
        BLOCK_CLASS_OFFSET as u64,
    );
    expect(
        "heap region offset mask",
        layout.heap_region_offset_mask,
        HEAP_REGION_OFFSET_MASK,
    );
    layout
}
