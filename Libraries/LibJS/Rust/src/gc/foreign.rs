/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! References from the runtime's cells to the cells of an embedder's C++ types, which LibGC allocates in the same heap.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use super::visitor::{EdgeStores, Trace, Visitor};
use crate::layout::cell::Gc;
use crate::layout::member::Member;

/// A reference to a C++ GC cell, such as the implementation object a host object wraps, which keeps that cell alive
/// for as long as the cell or root holding the slot is.
#[derive(Default)]
#[repr(transparent)]
pub struct ForeignCellSlot(Cell<Option<NonNull<c_void>>>);

impl ForeignCellSlot {
    pub const fn empty() -> Self {
        Self(Cell::new(None))
    }

    /// The slot of a new cell that is not in the heap yet, which needs no write barrier.
    ///
    /// # Safety
    ///
    /// As for set().
    pub const unsafe fn new(cell: Option<NonNull<c_void>>) -> Self {
        Self(Cell::new(cell))
    }

    #[inline]
    pub fn get(&self) -> Option<NonNull<c_void>> {
        self.0.get()
    }

    /// The cell, or null, as the C ABI passes it.
    #[inline]
    pub fn as_ptr(&self) -> *mut c_void {
        self.get().map_or(core::ptr::null_mut(), NonNull::as_ptr)
    }

    /// # Safety
    ///
    /// `cell` must be a live cell of the heap the runtime allocates from, C++ or Rust, which the slot then keeps alive.
    #[inline]
    pub unsafe fn set(&self, cell: Option<NonNull<c_void>>) {
        // SAFETY: A slot in the heap is in a live cell of the heap of this thread, as the cell is borrowed.
        unsafe { libgc_api::member::remember(self) };
        self.0.set(cell);
    }
}

// SAFETY: Visits the one cell the slot holds.
unsafe impl Trace for ForeignCellSlot {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(cell) = self.get() {
            // SAFETY: set() only stores cells of the heap, which the slot has kept alive.
            unsafe { visitor.visit_foreign_cell(cell) };
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: set() records every store.
        unsafe { EdgeStores::assume_recorded() }
    }
}

/// The cells of an embedder's C++ types, whose type the runtime does not know.
enum ForeignCell {}

/// A compressed reference to a C++ GC cell, as a field of a cell or of storage that a cell traces, which keeps that cell
/// alive for as long as the cell holding it is. Like a `Member`, it is never null and takes 4 bytes.
#[repr(transparent)]
pub struct ForeignCellMember(Member<ForeignCell>);

impl ForeignCellMember {
    /// # Safety
    ///
    /// `cell` must be a live cell of the heap the runtime allocates from, which the member then keeps alive.
    #[inline(always)]
    pub unsafe fn new(cell: NonNull<c_void>) -> Self {
        // SAFETY: The caller passes a live cell of the heap.
        Self(Member::new(unsafe { Gc::from_non_null(cell.cast()) }))
    }

    #[inline(always)]
    pub fn get(&self) -> NonNull<c_void> {
        self.0.get().as_non_null().cast()
    }
}

// SAFETY: Visits the one cell the member holds, through its slot.
unsafe impl Trace for ForeignCellMember {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.0.trace(visitor);
    }

    fn edge_stores() -> EdgeStores {
        Member::<ForeignCell>::edge_stores()
    }
}
