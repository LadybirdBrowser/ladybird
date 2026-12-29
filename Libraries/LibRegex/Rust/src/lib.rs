/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../RustPanic.rs"]
mod rust_panic;

#[cfg(test)]
#[path = "../../../../Tests/LibRegex/unicode_test_stubs.rs"]
mod unicode_test_stubs;

pub mod bytecode;
mod copy_out;
pub mod ffi;
mod literal_alternatives;
pub mod regex;
pub mod vm;
mod work_zone;
