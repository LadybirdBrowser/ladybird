/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(clippy::missing_safety_doc)]

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

use libxml_rust::Options;

// Parses the document in `size` readable bytes at `data`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuzz_xml(data: *const u8, size: usize) {
    // SAFETY: The caller passes `size` readable bytes.
    let source = unsafe { ak::slice_from_raw_parts(data, size) };
    libxml_rust::parse(source, Options::default());
}
