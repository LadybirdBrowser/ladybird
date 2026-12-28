/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stand-ins for the C++ functions of LibGfx, which the unit tests link without.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

// One counter stands in for each of LibGfx's process-wide counters: their values only need to be unique.
static NEXT: AtomicU64 = AtomicU64::new(1);

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_path_identity() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_structural_epoch() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_process_next_display_list_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// NB: The tests make no image frames.
#[unsafe(no_mangle)]
extern "C" fn ladybird_gfx_decoded_image_frame_release(_: *mut c_void) {}
