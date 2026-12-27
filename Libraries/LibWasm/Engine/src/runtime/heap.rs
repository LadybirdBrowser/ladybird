/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Where the runtime's garbage-collected objects and linear memories live: in the embedder's LibGC heap and primitive
//! storage, or in a standalone store's plain allocations and memory mappings.
//!
//! Cells start with a word that belongs to the runtime and a word that holds LibGC's mark, state, and kind. GC objects
//! (see gc.rs) are cells; so are runtime types, exceptions, and the cell that roots a store. The embedder's thread
//! stack, which holds the interpreter's frames, is scanned conservatively, and LibGC recognizes pointers into a cell,
//! so references with tags in their low bits keep their cells alive there too.

use core::ffi::c_void;

#[cfg(feature = "libgc")]
mod libgc;
#[cfg(feature = "libgc")]
pub use libgc::{GcHeap, Visitor};

/// The size of the words every cell starts with: one of the runtime's and one of LibGC's.
pub const CELL_HEADER_SIZE: usize = 16;

/// The byte after LibGC's in a cell, which holds the runtime's flags for the cell.
const CELL_FLAGS_OFFSET: usize = 11;
/// The cell keeps an object of the embedder's alive (see set_host_object()).
const CELL_FLAG_HOST_OBJECT: u8 = 1;

thread_local! {
    /// The object of the embedder's each cell of this thread's heap keeps alive, by cell.
    static HOST_OBJECTS: core::cell::RefCell<std::collections::HashMap<usize, *mut c_void>> = Default::default();
}

/// Have `cell` keep the embedder's cell `object` alive for as long as it lives itself, as an edge the collector follows
/// from it. An embedder's object that stands for `cell` and refers to it then stays the same object while `cell` lives,
/// and goes away with it.
///
/// # Safety
///
/// `cell` must be a live cell of the runtime, and `object` a cell of the same LibGC heap.
pub unsafe fn set_host_object(cell: *mut u8, object: *mut c_void) {
    HOST_OBJECTS.with_borrow_mut(|objects| objects.insert(cell.addr(), object));
    unsafe { *cell.add(CELL_FLAGS_OFFSET) |= CELL_FLAG_HOST_OBJECT };
}

/// The object `cell` keeps alive, or null if it keeps none.
///
/// # Safety
///
/// `cell` must be a live cell of the runtime.
pub unsafe fn host_object(cell: *mut c_void) -> *mut c_void {
    if unsafe { *cell.cast::<u8>().add(CELL_FLAGS_OFFSET) } & CELL_FLAG_HOST_OBJECT == 0 {
        return core::ptr::null_mut();
    }
    HOST_OBJECTS.with_borrow(|objects| objects.get(&cell.addr()).copied().unwrap_or(core::ptr::null_mut()))
}

/// Visit the object `cell` keeps alive, if it keeps one.
///
/// # Safety
///
/// `cell` must be a live cell of the runtime.
#[cfg(feature = "libgc")]
pub unsafe fn visit_host_object(cell: *mut c_void, visitor: &Visitor) {
    let object = unsafe { host_object(cell) };
    if !object.is_null() {
        visitor.visit_cell(object.cast());
    }
}

/// Forget the object `cell` keeps alive, as `cell` is going away.
///
/// # Safety
///
/// `cell` must be a cell of the runtime.
pub unsafe fn forget_host_object(cell: *mut c_void) {
    let flags = unsafe { &mut *cell.cast::<u8>().add(CELL_FLAGS_OFFSET) };
    if *flags & CELL_FLAG_HOST_OBJECT == 0 {
        return;
    }
    *flags &= !CELL_FLAG_HOST_OBJECT;
    // NB: A thread's cells are destroyed on the thread, unless it is exiting, when its table is gone already.
    let _ = HOST_OBJECTS.try_with(|objects| objects.borrow_mut().remove(&cell.addr()));
}

/// The cell types of the runtime, in the order of their allocators.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CellType {
    /// A GC object whose inline data has the size of the given size class.
    Object(usize),
    Rtt,
    Exception,
    #[cfg(feature = "libgc")]
    StoreRoot,
    /// A function, table, memory, global, tag, or instance (see entity.rs), by its ENTITY_* kind.
    Entity(usize),
}

pub use crate::abi::OBJECT_CELL_SIZE_CLASSES;

/// The size class of object cells of at least `size` bytes, which is at most the largest class.
pub fn object_size_class(size: usize) -> usize {
    OBJECT_CELL_SIZE_CLASSES
        .iter()
        .position(|&class| class >= size)
        .expect("object cells are at most the largest class")
}

/// The size of a cell of a type.
pub fn cell_size(cell_type: CellType) -> usize {
    match cell_type {
        CellType::Object(class) => OBJECT_CELL_SIZE_CLASSES[class],
        CellType::Rtt => CELL_HEADER_SIZE + size_of::<crate::abi::Rtt>().next_multiple_of(16),
        CellType::Exception => super::gc::EXCEPTION_CELL_SIZE,
        #[cfg(feature = "libgc")]
        CellType::StoreRoot => {
            const { assert!(align_of::<super::gc::tracing::StoreRootCell>() == 16) };
            size_of::<super::gc::tracing::StoreRootCell>()
        }
        CellType::Entity(kind) => super::entity::entity_cell_size(kind),
    }
}

pub enum Heap {
    /// Cells are plain allocations, which the store's entities are freed with, and memories are mappings of their own.
    Standalone(core::cell::RefCell<Vec<*mut u8>>),
    #[cfg(feature = "libgc")]
    Gc(GcHeap),
}

impl Heap {
    #[cfg(feature = "libgc")]
    pub(crate) fn gc(&self) -> Option<&GcHeap> {
        match self {
            Self::Standalone(_) => None,
            Self::Gc(heap) => Some(heap),
        }
    }

    /// Allocate a zero-filled cell. Garbage may be collected first, so every reference the caller holds outside of
    /// the stack and the cells the store reaches must be in a deferred section.
    pub(crate) fn allocate_cell(&self, cell_type: CellType) -> *mut u8 {
        match self {
            Self::Standalone(entities) => {
                let size = cell_size(cell_type);
                // NB: Standalone stores never free their cells, but drop their entities when they go away.
                let words = vec![0u128; size.div_ceil(16)].into_boxed_slice();
                let cell: *mut u8 = Box::leak(words).as_mut_ptr().cast();
                if matches!(cell_type, CellType::Entity(_)) {
                    entities.borrow_mut().push(cell);
                }
                cell
            }
            #[cfg(feature = "libgc")]
            Self::Gc(heap) => heap.allocate_cell(cell_type),
        }
    }

    /// Drop the entities of a standalone heap, whose store is going away.
    pub(crate) fn drop_standalone_entities(&self) {
        match self {
            Self::Standalone(entities) => {
                for cell in entities.take() {
                    unsafe { super::entity::destroy_entity(cell) };
                }
            }
            #[cfg(feature = "libgc")]
            Self::Gc(_) => {}
        }
    }

    /// Count memory a cell owns outside of the heap towards the next collection.
    pub fn did_allocate_external_memory(&self, _size: usize) {
        #[cfg(feature = "libgc")]
        if let Self::Gc(heap) = self {
            libgc_api::capi::gc_heap_did_allocate_external_memory(heap.heap(), _size);
        }
    }

    /// Like did_allocate_external_memory(), but leaves the collection to the next allocation.
    pub fn did_allocate_external_memory_without_collecting(&self, _size: usize) {
        #[cfg(feature = "libgc")]
        if let Self::Gc(heap) = self {
            libgc_api::capi::gc_heap_did_allocate_external_memory_without_collecting(heap.heap(), _size);
        }
    }

    /// Stop collecting garbage until the matching undefer_gc(), for code that keeps references where the collector
    /// does not look.
    pub fn defer_gc(&self) {
        #[cfg(feature = "libgc")]
        if let Self::Gc(heap) = self {
            heap.defer_gc();
        }
    }

    pub fn undefer_gc(&self) {
        #[cfg(feature = "libgc")]
        if let Self::Gc(heap) = self {
            heap.undefer_gc();
        }
    }
}

/// How the collector follows a value: not at all, as a reference in the any, extern, or exn hierarchy, or as a
/// function reference, which points into its function's cell.
pub const TRACE_NONE: u8 = 0;
pub const TRACE_REFERENCE: u8 = 1;
pub const TRACE_FUNCTION: u8 = 2;
