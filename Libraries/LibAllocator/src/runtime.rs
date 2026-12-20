/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::Domain;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr;

// A value can move between Rust static libraries linked into different
// shared libraries. They must all allocate and free through one process heap.
#[cfg(ladybird_links_ak)]
unsafe extern "C" {
    fn ladybird_heap_alloc(domain: u8, size: usize, alignment: usize) -> *mut u8;
    fn ladybird_heap_realloc(domain: u8, pointer: *mut u8, size: usize) -> *mut u8;
    fn ladybird_heap_free(pointer: *mut u8);
}

#[inline]
pub(crate) fn allocate(domain: Domain, layout: Layout) -> *mut u8 {
    if layout.size() == 0 {
        return layout.dangling_ptr().as_ptr();
    }
    #[cfg(ladybird_links_ak)]
    // SAFETY: Domain is a valid partition and Layout provides a nonzero power-of-two alignment.
    unsafe {
        ladybird_heap_alloc(domain as u8, layout.size(), layout.align())
    }
    #[cfg(ladybird_native_heap)]
    {
        crate::process::with(|heap| heap.allocate(domain, layout.size(), layout.align()))
    }
    #[cfg(not(any(ladybird_links_ak, ladybird_native_heap)))]
    {
        let _ = domain;
        // SAFETY: Standalone builds use the system allocator with a nonempty layout.
        unsafe { std::alloc::System.alloc(layout) }
    }
}

/// # Safety
/// The caller must own a live allocation made with this layout.
#[inline]
pub(crate) unsafe fn free(pointer: *mut u8, layout: Layout) {
    if layout.size() == 0 {
        return;
    }
    // SAFETY: The caller guarantees ownership, and allocate selects the same backend.
    unsafe {
        #[cfg(ladybird_links_ak)]
        ladybird_heap_free(pointer);
        #[cfg(ladybird_native_heap)]
        crate::process::with(|heap| heap.free(pointer));
        #[cfg(not(any(ladybird_links_ak, ladybird_native_heap)))]
        std::alloc::System.dealloc(pointer, layout);
    }
}

/// # Safety
/// The caller must own the allocation made with `domain` and `old`.
/// Both layouts must have nonzero size.
#[inline]
pub(crate) unsafe fn resize(domain: Domain, pointer: *mut u8, old: Layout, new: Layout) -> *mut u8 {
    // Raw realloc does not promise extended alignment. Allocate first so
    // failure leaves the old pointer and its contents intact.
    if old.align() != new.align() || new.align() > align_of::<usize>() {
        let replacement = allocate(domain, new);
        if !replacement.is_null() {
            // SAFETY: Both allocations are live and disjoint. Copy only their common extent.
            unsafe {
                ptr::copy_nonoverlapping(pointer, replacement, old.size().min(new.size()));
                free(pointer, old);
            }
        }
        return replacement;
    }

    // SAFETY: The live pointer came from this backend and the alignment is unchanged.
    unsafe {
        #[cfg(ladybird_links_ak)]
        {
            ladybird_heap_realloc(domain as u8, pointer, new.size().max(new.align()))
        }
        #[cfg(ladybird_native_heap)]
        {
            crate::process::with(|heap| heap.reallocate(domain, pointer, new.size()))
        }
        #[cfg(not(any(ladybird_links_ak, ladybird_native_heap)))]
        {
            std::alloc::System.realloc(pointer, old, new.size())
        }
    }
}

/// Fallback for standard library and third-party allocations. Only the
/// embedding application installs this as its global allocator.
pub struct Global;

// SAFETY: All operations use the same process heap. None allocate through
// the Rust global allocator, including when a block moves between threads.
unsafe impl GlobalAlloc for Global {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocate(Domain::opaque(layout), layout)
    }

    #[inline]
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: GlobalAlloc's caller owns this allocation.
        unsafe { free(pointer, layout) };
    }

    #[inline]
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: GlobalAlloc's caller guarantees ownership and a valid new size.
        unsafe {
            let new = Layout::from_size_align_unchecked(size, layout.align());
            resize(Domain::opaque(layout), pointer, layout, new)
        }
    }
}
