/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Roots of cells by their address.

use core::ffi::c_void;
use core::ptr::NonNull;

use crate::capi::{self, GCRoot};

/// Keeps a cell alive until it is dropped.
pub struct ForeignCellRoot(NonNull<GCRoot>);

impl ForeignCellRoot {
    /// # Safety
    ///
    /// `cell` must be a live cell, the call made on the thread that owns its heap, and the root dropped before that
    /// heap is destroyed.
    pub unsafe fn new(cell: NonNull<c_void>) -> Self {
        // SAFETY: The caller vouches for the cell.
        let root = unsafe { capi::gc_root_create(cell.as_ptr()) };
        Self(NonNull::new(root).expect("LibGC creates the root"))
    }

    pub fn cell(&self) -> NonNull<c_void> {
        // SAFETY: This value owns the root.
        let cell = unsafe { capi::gc_root_cell(self.0.as_ptr()) };
        NonNull::new(cell).expect("a root holds a cell")
    }
}

impl Drop for ForeignCellRoot {
    fn drop(&mut self) {
        // SAFETY: This value owns the root.
        unsafe { capi::gc_root_destroy(self.0.as_ptr()) };
    }
}
