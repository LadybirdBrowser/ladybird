/*
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebAssembly module decoder and validator, for FuzzWasmParser.

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

/// Compiles the module in `data`, which decodes and validates it.
///
/// # Safety
///
/// `data` must point to `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fuzz_wasm_parser(data: *const u8, size: usize) {
    // SAFETY: The caller passes `size` readable bytes.
    let bytes = unsafe { ak::slice_from_raw_parts(data, size) };
    let _ = libwasm_module::compile(bytes);
}
