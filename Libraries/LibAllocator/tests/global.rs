/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(feature = "std")]

use liballocator::Global;
use std::alloc::{GlobalAlloc, Layout};

#[global_allocator]
static HEAP: Global = Global;

#[test]
fn resize_preserves_alignment_and_contents() {
    for alignment in [1, 2, 4, 8, 16, 32, 128, 4096, 16384] {
        let layout = |size| Layout::from_size_align(size, alignment).unwrap();
        // SAFETY: Each successful operation replaces the previous block.
        // Every read and write stays within its currently requested size.
        unsafe {
            let pointer = HEAP.alloc_zeroed(layout(31));
            assert!(!pointer.is_null());
            assert!(pointer.addr().is_multiple_of(alignment));
            assert_eq!(pointer.cast::<[u8; 31]>().read(), [0; 31]);
            pointer.write_bytes(0x5a, 31);
            let grown = HEAP.realloc(pointer, layout(31), 127);
            assert!(!grown.is_null());
            assert!(grown.addr().is_multiple_of(alignment));
            assert_eq!(grown.cast::<[u8; 31]>().read(), [0x5a; 31]);
            let shrunk = HEAP.realloc(grown, layout(127), 7);
            assert!(!shrunk.is_null());
            assert!(shrunk.addr().is_multiple_of(alignment));
            assert_eq!(shrunk.cast::<[u8; 7]>().read(), [0x5a; 7]);
            HEAP.dealloc(shrunk, layout(7));
        }
    }
}

#[test]
fn allocations_can_outlive_their_thread() {
    #[repr(align(128))]
    struct Aligned([u8; 257]);

    let value = std::thread::spawn(|| Box::new(Aligned([0x7b; 257]))).join().unwrap();
    assert_eq!(value.0, [0x7b; 257]);
}
