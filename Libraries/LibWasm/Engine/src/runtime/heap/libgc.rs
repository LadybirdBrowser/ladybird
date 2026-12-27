/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{
    CELL_FLAGS_OFFSET, CELL_HEADER_SIZE, CellType, OBJECT_CELL_SIZE_CLASSES, TRACE_FUNCTION, TRACE_REFERENCE, cell_size,
};
use core::ffi::{c_char, c_void};
use core::ptr::NonNull;
use libgc_api::capi::{self, CellTypeInfo, GCAllocator, GCHeap, GCVisitor};
use libgc_api::cell::{CELL_KIND_OTHER, CELL_STATE_LIVE};
use std::sync::OnceLock;

/// The allocators of the runtime's cell types, which LibGC requires to outlive every heap, so there is one set of
/// them for the process.
struct Allocators {
    objects: Vec<*mut GCAllocator>,
    rtt: *mut GCAllocator,
    exception: *mut GCAllocator,
    store_root: *mut GCAllocator,
    entities: Vec<*mut GCAllocator>,
}

// The allocators are only handles: LibGC never changes them, and keeps what it allocates with in each heap.
unsafe impl Send for Allocators {}
unsafe impl Sync for Allocators {}

static ALLOCATORS: OnceLock<Allocators> = OnceLock::new();

unsafe extern "C" fn class_name(_: *const c_void, length: *mut usize) -> *const c_char {
    const NAME: &str = "WebAssembly cell";
    unsafe { length.write(NAME.len()) };
    NAME.as_ptr().cast()
}

/// What LibGC knows each cell type by: its size and name, and the functions it visits and destroys cells with.
fn type_info(cell_type: CellType) -> (&'static CellTypeInfo, &'static str) {
    use crate::runtime::{entity, gc::tracing};
    type VisitEdges = unsafe extern "C" fn(*mut c_void, *mut GCVisitor);
    type Destroy = unsafe extern "C" fn(*mut c_void);
    type ExternalMemorySize = unsafe extern "C" fn(*const c_void) -> usize;
    let (visit_edges, destroy, external_memory_size, name): (VisitEdges, Destroy, Option<ExternalMemorySize>, _) =
        match cell_type {
            CellType::Object(_) => (
                tracing::object_visit_edges,
                tracing::object_destroy,
                Some(tracing::object_external_memory_size),
                "WebAssembly object",
            ),
            CellType::Rtt => (
                tracing::rtt_visit_edges,
                tracing::rtt_destroy,
                None,
                "WebAssembly runtime type",
            ),
            CellType::Exception => (
                tracing::exception_visit_edges,
                tracing::exception_destroy,
                None,
                "WebAssembly exception",
            ),
            CellType::StoreRoot => (
                tracing::store_root_visit_edges,
                libgc_api::cell::destroy::<tracing::StoreRootCell>,
                None,
                "WebAssembly store",
            ),
            CellType::Entity(kind) => (
                entity::entity_visit_edges,
                entity::entity_destroy,
                matches!(kind, entity::ENTITY_MEMORY | entity::ENTITY_TABLE)
                    .then_some(entity::entity_external_memory_size as ExternalMemorySize),
                entity::ENTITY_NAMES[kind],
            ),
        };
    let info = Box::leak(Box::new(CellTypeInfo {
        cell_size: cell_size(cell_type) as u32,
        // NB: Objects come in sizes 8 bytes apart, and their fields are aligned to at most 8 bytes.
        alignment: if matches!(cell_type, CellType::Object(_)) {
            8
        } else {
            16
        },
        kind: CELL_KIND_OTHER,
        visit_edges,
        finalize: None,
        destroy: Some(destroy),
        external_memory_size,
        class_name: Some(class_name),
        traced_on_owner_thread: None,
    }));
    (info, name)
}

impl Allocators {
    fn new() -> Self {
        let create = |cell_type: CellType| {
            let (info, name) = type_info(cell_type);
            let allocator =
                unsafe { capi::gc_allocator_create(info, name.as_ptr().cast(), name.len(), core::ptr::null()) };
            // NB: Tracing reaches the host objects of the thread that owns the heap (see HOST_OBJECTS), and the
            //     embedder's visit callbacks, so the cells of these allocators are only traced on that thread.
            unsafe { capi::gc_allocator_set_traced_on_owner_thread_only(allocator) };
            allocator
        };
        Self {
            objects: (0..OBJECT_CELL_SIZE_CLASSES.len())
                .map(|class| create(CellType::Object(class)))
                .collect(),
            rtt: create(CellType::Rtt),
            exception: create(CellType::Exception),
            store_root: create(CellType::StoreRoot),
            entities: (0..crate::runtime::entity::ENTITY_KIND_COUNT)
                .map(|kind| create(CellType::Entity(kind)))
                .collect(),
        }
    }

    fn of(&self, cell_type: CellType) -> *mut GCAllocator {
        match cell_type {
            CellType::Object(class) => self.objects[class],
            CellType::Rtt => self.rtt,
            CellType::Exception => self.exception,
            CellType::StoreRoot => self.store_root,
            CellType::Entity(kind) => self.entities[kind],
        }
    }
}

/// A LibGC heap.
pub struct GcHeap {
    pub(crate) raw: NonNull<GCHeap>,
    allocators: &'static Allocators,
    /// How many defer_gc() calls have no matching undefer_gc() yet.
    deferrals: core::cell::Cell<u32>,
}

impl GcHeap {
    pub(crate) fn new(raw: NonNull<GCHeap>) -> Self {
        const { assert!(libgc_api::layout::CELL_KIND_OFFSET < CELL_FLAGS_OFFSET && CELL_FLAGS_OFFSET < CELL_HEADER_SIZE) };
        Self {
            raw,
            allocators: ALLOCATORS.get_or_init(|| {
                libgc_api::layout::check_layout();
                Allocators::new()
            }),
            deferrals: core::cell::Cell::new(0),
        }
    }

    pub(crate) fn heap(&self) -> &GCHeap {
        // SAFETY: Store::with_heap requires the heap to outlive the store.
        unsafe { self.raw.as_ref() }
    }

    pub(super) fn allocate_cell(&self, cell_type: CellType) -> *mut u8 {
        let size = cell_size(cell_type);
        unsafe {
            let cell: *mut u8 = capi::gc_heap_allocate_cell(self.raw.as_ptr(), self.allocators.of(cell_type)).cast();
            assert!(!cell.is_null(), "LibGC allocates the cell");
            core::ptr::write_bytes(cell, 0, size);
            *cell.add(libgc_api::layout::CELL_STATE_OFFSET) = CELL_STATE_LIVE;
            *cell.add(libgc_api::layout::CELL_KIND_OFFSET) = CELL_KIND_OTHER;
            cell
        }
    }

    pub(super) fn defer_gc(&self) {
        self.deferrals.set(self.deferrals.get() + 1);
        capi::gc_heap_defer_gc(self.heap());
    }

    pub(super) fn undefer_gc(&self) {
        self.deferrals.set(self.deferrals.get() - 1);
        capi::gc_heap_undefer_gc(self.heap());
    }

    pub(crate) fn is_gc_deferred(&self) -> bool {
        self.deferrals.get() != 0
    }
}

/// A visitor LibGC passes to the cells' visit_edges, which follows WebAssembly references.
pub struct Visitor {
    raw: *mut GCVisitor,
}

impl Visitor {
    /// # Safety
    ///
    /// `raw` must be a live LibGC visitor for every use of the returned visitor.
    pub unsafe fn new(raw: *mut GCVisitor) -> Self {
        Self { raw }
    }

    /// The LibGC visitor itself, for an embedder to visit its cells with.
    pub fn raw(&self) -> *mut GCVisitor {
        self.raw
    }

    /// Visits a cell of the embedder by its address.
    ///
    /// # Safety
    ///
    /// `cell` must be a live cell of the heap.
    pub unsafe fn visit_foreign_cell(&self, cell: NonNull<c_void>) {
        self.visit_cell(cell.as_ptr().cast());
    }

    pub(crate) fn visit_cell(&self, cell: *mut u8) {
        unsafe { capi::gc_visitor_visit_cell(self.raw, cell.cast()) };
    }

    /// Visits the cells of `heap` that one of the `count` words at `words` may refer to, which a collection then
    /// leaves where they are.
    ///
    /// # Safety
    ///
    /// The words must be valid to read, `heap` the LibGC heap whose cells are being visited, and the thread the one
    /// that owns that heap.
    #[cfg(wasm_suspendable_calls)]
    pub(crate) unsafe fn visit_conservatively(&self, heap: &GCHeap, words: *const usize, count: usize) {
        // SAFETY: The caller keeps the contract.
        unsafe { capi::gc_visitor_visit_conservatively(self.raw, heap, words, count) };
    }

    /// Visit a value of a type whose TRACE_* kind is `trace`.
    pub fn visit_value(&self, value: u64, trace: u8) {
        match trace {
            TRACE_REFERENCE => self.visit_reference(value),
            TRACE_FUNCTION if value != 0 => self.visit_cell((value as *mut u8).wrapping_sub(CELL_HEADER_SIZE)),
            _ => {}
        }
    }

    /// Visit a reference in the any, extern, or exn hierarchy, whose kind is in its low bits (see gc.rs).
    pub fn visit_reference(&self, reference: u64) {
        if reference == 0 || reference & 1 != 0 {
            return;
        }
        // NB: An embedder's host value is the address of one of its cells, with bit 1 set.
        self.visit_cell((reference & !3) as *mut u8);
    }
}
