/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Allocating the cells that only the main thread makes and traces, whose types keep their state in `Cell`s.

use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ptr::NonNull;

use libgc_api::capi;
use libgc_api::capi::CellTypeInfo;
use libgc_api::cell::Allocator;
use libgc_api::cell::RustCell;
use libgc_api::cell::allocate_with;

use crate::dom::node_ref::NodeRef;
use crate::stage::MainThread;

/// The header of a cell, which LibGC keeps.
#[repr(C)]
pub(crate) struct CellHeader(UnsafeCell<[u64; 2]>);

impl CellHeader {
    /// The header of a live cell of GC::CellKind::Other whose identity was never hashed.
    pub(crate) const fn new() -> Self {
        Self(UnsafeCell::new([0; 2]))
    }
}

/// An allocator of the cells of `T`, which LibGC traces on the main thread only.
///
/// Only a ScriptHook can run script, or update style or layout.
pub(crate) struct MainThreadAllocator<T> {
    type_info: &'static CellTypeInfo,
    allocator: OnceCell<Allocator>,
    cells: PhantomData<fn() -> T>,
}

// SAFETY: Only the main thread reaches the allocator, as the token that allocate() takes proves.
unsafe impl<T> Sync for MainThreadAllocator<T> {}

impl<T: RustCell> MainThreadAllocator<T> {
    /// # Safety
    ///
    /// `type_info` must be that of `T`, and the allocator a static.
    pub(crate) const unsafe fn new(type_info: &'static CellTypeInfo) -> Self {
        Self {
            type_info,
            allocator: OnceCell::new(),
            cells: PhantomData,
        }
    }

    /// Allocates `cell` in the heap of `document`. Can collect garbage.
    pub(crate) fn allocate(&self, _main_thread: &mut MainThread<'_>, document: NodeRef, cell: T) -> NonNull<T> {
        let allocator = self.allocator.get_or_init(|| {
            // SAFETY: The allocator lives for the rest of the process, as the heaps it allocates from may, and the
            //         address of the type info, which lives as long, is unique to the type.
            unsafe {
                let allocator = Allocator::new(self.type_info, T::NAME, core::ptr::from_ref(self.type_info).cast());
                capi::gc_allocator_set_traced_on_owner_thread_only(allocator.as_raw());
                allocator
            }
        });
        // SAFETY: The heap of the document is that of the main thread, whose token the caller holds, and the allocator
        //         is one of cells of T.
        unsafe { allocate_with(document.document_core().heap(), allocator, |_| cell) }
    }
}
