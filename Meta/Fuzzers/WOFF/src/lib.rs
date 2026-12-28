/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The crate is empty in its cargo test binary, which links none of the C++ that libgfx_rust calls into.

#![cfg(not(test))]
#![allow(clippy::missing_safety_doc)]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

use libgfx_rust::font_data::FontData;

// Loads the font file, packed or not, in `size` readable bytes at `data`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuzz_woff(data: *const u8, size: usize) {
    // SAFETY: The caller passes `size` readable bytes.
    let bytes = unsafe { ak::slice_from_raw_parts(data, size) };
    let _ = FontData::unpack(bytes).and_then(|font_data| font_data.typeface(0, None));
}
