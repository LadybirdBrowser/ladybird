/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Walks over the cells of a heap, for code that looks for cells it knows nothing of.
//!
//! What the last collection found dead is left out, but what died since is not. A walk gathers its cells before it first
//! calls back, and nothing is collected until it is over, so the callback may allocate. It must not release a storage cell,
//! see [`crate::capi::gc_heap_try_resize_large_storage_cell`], whose address the walk could still pass.

use core::ffi::{c_char, c_void};
use core::ptr::NonNull;

use crate::capi::{GCHeap, gc_cell_for_each_edge, gc_heap_for_each_cell, gc_heap_for_each_explicit_root};

unsafe extern "C" fn call_with_cell<F: FnMut(NonNull<c_void>)>(context: *mut c_void, cell: NonNull<c_void>) {
    // SAFETY: The context is the callback of a walk that is not over.
    unsafe { (*context.cast::<F>())(cell) };
}

/// Calls back with each cell of the heap.
pub fn for_each_cell<F: FnMut(NonNull<c_void>)>(heap: &GCHeap, mut callback: F) {
    // SAFETY: The callback outlives the walk.
    unsafe { gc_heap_for_each_cell(heap, call_with_cell::<F>, (&raw mut callback).cast()) };
}

/// Calls back with each cell that a root, a container of roots or a member in another heap keeps alive, and with what
/// that root is, for a person to read. Cells that only the embedder, the stack or the registers keep alive are left out.
pub fn for_each_explicit_root<F: FnMut(NonNull<c_void>, &str)>(heap: &GCHeap, mut callback: F) {
    unsafe extern "C" fn call_with_root<F: FnMut(NonNull<c_void>, &str)>(
        context: *mut c_void,
        cell: NonNull<c_void>,
        description: *const c_char,
        description_length: usize,
    ) {
        // SAFETY: The context is the callback of a walk that is not over, and the description is lent for the call.
        let (callback, description) = unsafe {
            (
                &mut *context.cast::<F>(),
                ak::slice_from_raw_parts(description.cast::<u8>(), description_length),
            )
        };
        callback(cell, &String::from_utf8_lossy(description));
    }
    // SAFETY: The callback outlives the walk.
    unsafe { gc_heap_for_each_explicit_root(heap, call_with_root::<F>, (&raw mut callback).cast()) };
}

/// Calls back with each cell that the cell visits, as often as it visits it.
///
/// # Safety
///
/// `cell` must be a live cell, and the call made on the thread that owns its heap.
pub unsafe fn for_each_edge_of<F: FnMut(NonNull<c_void>)>(cell: NonNull<c_void>, mut callback: F) {
    // SAFETY: The caller vouches for the cell, and the callback outlives the walk.
    unsafe { gc_cell_for_each_edge(cell.as_ptr(), call_with_cell::<F>, (&raw mut callback).cast()) };
}
