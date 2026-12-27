/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The memory that the Compositor has for canvases and the objects of their contexts. Only a collection can free that of
//! an object that a page let go of, so it counts towards the next one.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::capi;

/// The most that counts for one object, as a call that asks for more memory than there is fails later on.
const MAX_COUNTED_SIZE: usize = 1 << 30;

/// The memory of all objects of a thread.
struct MemoryOfThisThread {
    size: Cell<usize>,
    /// The most there was since the last collection that freed any, all of which counts towards the next collection.
    ///
    /// NB: Only what goes beyond it counts. A page that replaces a texture for every frame, and deletes each one, has no
    ///     garbage, and would start a collection every few frames if each texture counted.
    peak_size: Cell<usize>,
}

thread_local! {
    static MEMORY_OF_THIS_THREAD: MemoryOfThisThread = const {
        MemoryOfThisThread {
            size: Cell::new(0),
            peak_size: Cell::new(0),
        }
    };
}

/// The memory that the Compositor has for the object that owns this, which is dropped with it.
#[derive(Default)]
pub(crate) struct CompositorMemory {
    size: Cell<usize>,
}

impl CompositorMemory {
    pub(crate) fn size(&self) -> usize {
        self.size.get()
    }

    /// Notes that the object has `size` bytes now. This never collects.
    ///
    /// # Safety
    ///
    /// `cell` must be a live cell of the heap that the object is in.
    pub(crate) unsafe fn set_size(&self, cell: NonNull<c_void>, size: usize) {
        let size = size.min(MAX_COUNTED_SIZE);
        let previous_size = self.size.replace(size);
        let growth = MEMORY_OF_THIS_THREAD.with(|memory| {
            let new_size = memory.size.get() - previous_size + size;
            memory.size.set(new_size);
            let growth = new_size.saturating_sub(memory.peak_size.get());
            memory.peak_size.set(memory.peak_size.get() + growth);
            growth
        });
        if growth != 0 {
            // SAFETY: The caller passes a live cell, whose heap outlives it.
            let heap = unsafe { &*capi::gc_cell_heap(cell.as_ptr()) };
            capi::gc_heap_did_allocate_external_memory_without_collecting(heap, growth);
        }
    }

    /// Notes that a collection found the object dead, and that its memory goes away.
    pub(crate) fn did_collect(&self) {
        let size = self.size.replace(0);
        if size != 0 {
            MEMORY_OF_THIS_THREAD.with(|memory| {
                memory.size.set(memory.size.get() - size);
                memory.peak_size.set(memory.size.get());
            });
        }
    }
}

impl Drop for CompositorMemory {
    fn drop(&mut self) {
        self.did_collect();
    }
}
